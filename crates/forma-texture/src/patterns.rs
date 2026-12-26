//! One function per surface. `height` is in arbitrary units scaled by the pattern's relief.

use std::f32::consts::TAU;

use crate::noise::{fbm, hash, noise, voronoi};

pub struct Texel {
    pub mix: f32,
    pub height: f32,
    pub rough: f32,
}

fn t(mix: f32, height: f32, rough: f32) -> Texel {
    Texel { mix, height, rough }
}

fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fibres along U: growth rings across V, bent by slow noise, with fine pores.
fn timber(u: f32, v: f32, seed: u32) -> (f32, f32) {
    let bend = fbm(u, v, 2, 4, 3, seed);
    let ring = (v * 13.0 + bend * 1.7 + fbm(u, v, 3, 24, 2, seed + 7) * 0.4).rem_euclid(1.0);
    // Late wood darkens slowly and ends sharply.
    let late = smooth(0.35, 0.9, ring) * (1.0 - smooth(0.93, 1.0, ring));
    let fibre = noise(u, v, 12, 220, seed + 3);
    let pore = smooth(0.62, 0.85, noise(u, v, 90, 300, seed + 5));
    let mix = late * 0.7 + (fibre - 0.5) * 0.3 + pore * 0.25 + (fbm(u, v, 3, 3, 3, seed + 9) - 0.5) * 0.5 + 0.1;
    (mix, fibre * 0.4 - pore * 0.5 + late * 0.3)
}

fn wood(u: f32, v: f32) -> Texel {
    let (mix, h) = timber(u, v, 11);
    t(mix, h, mix * 0.12 - 0.06)
}

fn planks(u: f32, v: f32) -> Texel {
    let row = (v * 6.0).floor();
    let shift = hash(row as i32, 0, 21);
    let along = (u * 2.0 + shift).rem_euclid(2.0);
    let board = along.floor();
    let id = hash(row as i32, board as i32, 22);
    let (mix, h) = timber((u + id * 7.3).fract(), (v + id * 3.7).fract(), 30 + (id * 5.0) as u32);
    let dv = ((v * 6.0).fract() - 0.5).abs();
    let du = ((along.fract() - 0.5).abs() - 0.5).abs() * 0.5;
    let gap = 1.0 - smooth(0.0015, 0.005, du).min(smooth(0.006, 0.026, 0.5 - dv));
    let mix = mix * 0.75 + (id - 0.5) * 0.45 + 0.08;
    t(mix.clamp(0.0, 1.0).max(gap), h * 0.5 - gap * 3.0, gap * 0.3 - 0.05 + id * 0.08)
}

/// R is the mortar.
fn brick(u: f32, v: f32) -> Texel {
    let row = (v * 8.0).floor();
    let x = u * 4.0 + (row as i32 % 2) as f32 * 0.5;
    let id = hash((x.floor() as i32).rem_euclid(4), row as i32, 41);
    let rag = (fbm(u, v, 48, 48, 3, 42) - 0.5) * 0.09;
    // Distance to the brick's edge in brick heights.
    let du = (0.5 - (x.fract() - 0.5).abs()) * 2.0;
    let dv = 0.5 - ((v * 8.0).fract() - 0.5).abs();
    let inside = du.min(dv) + rag * 0.6;
    let body = smooth(0.06, 0.10, inside);
    let speckle = smooth(0.66, 0.8, noise(u, v, 160, 160, 43));
    let tone = (id - 0.5) * 0.34 + (fbm(u, v, 16, 16, 3, 44) - 0.5) * 0.3;
    let grain = fbm(u, v, 96, 96, 3, 45);
    let mortar = 1.0 - body;
    let mix = mortar + body * (tone + speckle * 0.16 + 0.05).clamp(0.0, 0.4);
    let height = smooth(0.04, 0.2, inside) * 3.0 + body * (grain * 0.9 - speckle * 0.6 + id * 0.5) + mortar * grain * 0.8;
    t(mix, height, mortar * 0.2 - speckle * 0.05)
}

fn tiles(u: f32, v: f32) -> Texel {
    let (x, y) = (u * 4.0, v * 4.0);
    let id = hash(x.floor() as i32, y.floor() as i32, 51);
    let d = (0.5 - (x.fract() - 0.5).abs()).min(0.5 - (y.fract() - 0.5).abs());
    let body = smooth(0.012, 0.022, d);
    let cloud = fbm(u, v, 8, 8, 4, 52);
    let mix = (1.0 - body) + body * ((id - 0.5) * 0.14 + (cloud - 0.5) * 0.18 + 0.08).max(0.0);
    let height = smooth(0.012, 0.05, d) * 3.0 + noise(u, v, 12, 12, 53) * 0.35;
    t(mix, height, (1.0 - body) * 0.45 - body * 0.12)
}

fn concrete(u: f32, v: f32) -> Texel {
    let cloud = fbm(u, v, 4, 4, 5, 61);
    let grain = noise(u, v, 256, 256, 62);
    let pit = voronoi(u, v, 26, 26, 1.0, 63);
    let hole = if pit.id > 0.72 { 1.0 - smooth(0.05, 0.14 + (pit.id - 0.72) * 0.5, pit.near) } else { 0.0 };
    let mix = (cloud - 0.45) * 0.9 + (grain - 0.5) * 0.22 + hole * 0.55 + 0.12;
    t(mix, cloud * 1.2 + grain * 0.35 - hole * 2.5, (cloud - 0.5) * 0.25)
}

/// Irregular flagstones with mortar between them.
fn stone(u: f32, v: f32) -> Texel {
    let wu = u + (fbm(u, v, 6, 6, 3, 71) - 0.5) * 0.07;
    let wv = v + (fbm(u, v, 6, 6, 3, 72) - 0.5) * 0.07;
    let c = voronoi(wu, wv, 5, 6, 0.85, 73);
    let body = smooth(0.035, 0.075, c.border);
    let rock = fbm(u, v, 12, 12, 5, 74);
    let mix = (1.0 - body) + body * ((c.id - 0.5) * 0.55 + (rock - 0.5) * 0.6 + 0.22).clamp(0.0, 0.7);
    let height = smooth(0.02, 0.22, c.border) * 5.0 + body * rock * 4.0 + noise(u, v, 128, 128, 75) * 0.5;
    t(mix, height, (1.0 - body) * 0.2)
}

fn marble(u: f32, v: f32) -> Texel {
    let wu = u + (fbm(u, v, 3, 3, 5, 81) - 0.5) * 0.55;
    let wv = v + (fbm(u, v, 3, 3, 5, 82) - 0.5) * 0.55;
    let vein = |k: f32, seed: u32, width: f32| {
        let n = fbm(wu, wv, k as i32, k as i32, 4, seed);
        (1.0 - (n - 0.5).abs() / width).max(0.0).powf(1.6)
    };
    let big = vein(3.0, 83, 0.035) * smooth(0.3, 0.65, noise(u, v, 4, 4, 84));
    let fine = vein(9.0, 85, 0.03) * 0.45 * smooth(0.35, 0.7, noise(u, v, 6, 6, 86));
    let cloud = smooth(0.4, 0.8, fbm(wu, wv, 4, 4, 4, 87)) * 0.28;
    t(big.max(fine) + cloud, 0.0, -0.22 + big * 0.08)
}

fn grain(u: f32, v: f32) -> Texel {
    let a = noise(u, v, 256, 256, 91);
    let b = fbm(u, v, 64, 64, 2, 92);
    t((a - 0.5) * 0.7 + (b - 0.5) * 0.8 + 0.3, a * 0.6 + b, (a - 0.5) * 0.15)
}

fn brushed(u: f32, v: f32) -> Texel {
    let line = fbm(u, v, 3, 200, 3, 101);
    let fine = noise(u, v, 16, 512, 102);
    t((line - 0.5) * 0.5 + (fine - 0.5) * 0.25 + 0.2, line * 0.8 + fine * 0.5, (line - 0.5) * 0.45 + (fine - 0.5) * 0.15)
}

fn fabric(u: f32, v: f32) -> Texel {
    const N: f32 = 40.0;
    let (x, y) = (u * N, v * N);
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    // Plain weave: the thread on top alternates.
    let over = (ix + iy) % 2 == 0;
    let (across, along, tone) = if over { (x.fract(), y.fract(), hash(ix, 0, 111)) } else { (y.fract(), x.fract(), hash(iy, 1, 111)) };
    let round = (across * TAU * 0.5).sin().max(0.0).sqrt();
    let dip = 0.65 + 0.35 * (along * TAU * 0.5).sin();
    let fuzz = noise(u, v, 256, 256, 112);
    let h = round * dip;
    let mix = (1.0 - h) * 0.75 + (tone - 0.5) * 0.35 + (fuzz - 0.5) * 0.3 + if over { 0.0 } else { 0.12 };
    t(mix, h * 2.2 + fuzz * 0.3, 0.15)
}

fn leather(u: f32, v: f32) -> Texel {
    let wu = u + (noise(u, v, 24, 24, 121) - 0.5) * 0.022;
    let wv = v + (noise(u, v, 24, 24, 122) - 0.5) * 0.022;
    let c = voronoi(wu, wv, 22, 22, 0.9, 123);
    let crease = 1.0 - smooth(0.0, 0.2, c.border);
    let pores = noise(u, v, 200, 200, 124);
    let cloud = fbm(u, v, 5, 5, 4, 125);
    let mix = crease * 0.55 + (cloud - 0.5) * 0.5 + (c.id - 0.5) * 0.18 + 0.15;
    t(mix, smooth(0.0, 0.45, c.border) * 2.2 + pores * 0.45 + cloud, crease * 0.2 - 0.08)
}

fn grass(u: f32, v: f32) -> Texel {
    let mut blade = 0.0f32;
    let mut tone = 0.3;
    // Three layers of short slanted blades, the highest one wins.
    for layer in 0..3u32 {
        let n = 30 + layer as i32 * 7;
        let (x, y) = (u * n as f32, v * n as f32);
        let (ix, iy) = (x.floor() as i32, y.floor() as i32);
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (cx, cy) = ((ix + dx).rem_euclid(n), (iy + dy).rem_euclid(n));
                let seed = 131 + layer * 5;
                let px = (ix + dx) as f32 + hash(cx, cy, seed) - x;
                let py = (iy + dy) as f32 + hash(cx, cy, seed + 1) - y;
                let lean = (hash(cx, cy, seed + 2) - 0.5) * 2.2;
                let (s, c) = lean.sin_cos();
                let (across, along) = (px * c + py * s, -px * s + py * c);
                let k = 1.0 - (across * across / 0.02 + along * along / 0.8);
                if k > 0.0 {
                    let h = k.sqrt() * (0.5 + 0.5 * hash(cx, cy, seed + 3)) * (0.6 - along * 0.4);
                    if h > blade {
                        (blade, tone) = (h, hash(cx, cy, seed + 4));
                    }
                }
            }
        }
    }
    let patch = fbm(u, v, 4, 4, 3, 139);
    let mix = (1.0 - blade.min(1.0)) * 0.65 + (tone - 0.5) * 0.35 + (patch - 0.5) * 0.7 + 0.1;
    t(mix, blade * 4.0, 0.1)
}

fn sand(u: f32, v: f32) -> Texel {
    let warp = fbm(u, v, 3, 3, 3, 141);
    let ripple = ((v * 9.0 + (u * TAU * 2.0).sin() * 0.18 + warp * 2.2) * TAU).sin() * 0.5 + 0.5;
    let grain = noise(u, v, 256, 256, 142);
    let speck = smooth(0.72, 0.9, noise(u, v, 180, 180, 143));
    let mix = (grain - 0.5) * 0.35 + speck * 0.5 + (1.0 - ripple) * 0.15 + (warp - 0.5) * 0.3 + 0.1;
    t(mix, ripple * ripple * 3.5 + grain * 0.6, 0.1)
}

/// R is the corrosion over clean metal.
fn rust(u: f32, v: f32) -> Texel {
    let n = fbm(u, v, 5, 5, 6, 151);
    let patch = smooth(0.46, 0.56, n);
    let flake = fbm(u, v, 40, 40, 3, 152);
    let halo = smooth(0.40, 0.5, n) * (1.0 - patch) * flake;
    let mix = patch * (0.72 + (flake - 0.5) * 0.9) + halo * 0.6 + noise(u, v, 128, 128, 153) * 0.05;
    t(mix, patch * (1.2 + flake * 2.5), patch * 0.4 - 0.08 + halo * 0.2)
}

fn checker(u: f32, v: f32) -> Texel {
    let odd = ((u * 4.0) as i32 + (v * 4.0) as i32) % 2;
    t(odd as f32, 0.0, 0.0)
}

fn stripes(u: f32, _: f32) -> Texel {
    t(if (u * 6.0).fract() < 0.5 { 0.0 } else { 1.0 }, 0.0, 0.0)
}

fn water(u: f32, v: f32) -> Texel {
    let wu = u + (fbm(u, v, 3, 3, 3, 161) - 0.5) * 0.18;
    let wv = v + (fbm(u, v, 3, 3, 3, 162) - 0.5) * 0.18;
    let swell = fbm(wu, wv, 5, 7, 4, 163);
    let chop = fbm(wu, wv, 16, 22, 3, 164);
    let h = swell * 5.0 + (1.0 - (chop - 0.5).abs() * 2.0) * 1.2;
    t(smooth(0.3, 0.75, swell) * 0.8, h, -0.4)
}

fn snow(u: f32, v: f32) -> Texel {
    let drift = fbm(u, v, 4, 4, 5, 171);
    let grain = noise(u, v, 220, 220, 172);
    let sparkle = smooth(0.82, 0.95, noise(u, v, 256, 256, 173));
    let mix = (1.0 - drift) * 0.55 + (grain - 0.5) * 0.12;
    t(mix, drift * 9.0 + grain * 0.5, 0.15 - sparkle * 0.6)
}

fn bark(v: f32, u: f32) -> Texel {
    let wu = u + (fbm(u, v, 4, 8, 3, 181) - 0.5) * 0.12;
    let wv = v + (fbm(u, v, 8, 8, 3, 182) - 0.5) * 0.06;
    // Transposed: the long plates run along V, up a trunk.
    let c = voronoi(wu, wv, 3, 14, 0.9, 183);
    let plate = smooth(0.0, 0.28, c.border);
    let ridge = fbm(wu, wv, 6, 90, 3, 184);
    let mix = (1.0 - plate) * 0.8 + (ridge - 0.5) * 0.6 + (c.id - 0.5) * 0.25 + 0.12;
    t(mix, plate * 6.0 + ridge * 3.0, 0.2)
}

/// Rows of overlapping rounded tiles, the upper row lying on the lower one.
fn roof(u: f32, v: f32) -> Texel {
    const ROWS: f32 = 8.0;
    const COLS: f32 = 8.0;
    let y = v * ROWS;
    let mut row = y.floor() as i32;
    let local = |row: i32| {
        let x = u * COLS + row.rem_euclid(2) as f32 * 0.5;
        (x.floor() as i32, x.fract() - 0.5)
    };
    let mut f = y - row as f32;
    // The row above reaches down with its rounded end.
    let (col_up, x_up) = local(row - 1);
    let reach = 0.32 * (1.0 - (x_up * 2.0) * (x_up * 2.0)).max(0.0).sqrt();
    let (col, x) = if f < reach {
        row -= 1;
        f += 1.0;
        (col_up, x_up)
    } else {
        local(row)
    };
    let id = hash(col.rem_euclid(COLS as i32), row.rem_euclid(ROWS as i32), 191);
    let round = (1.0 - (x * 2.0) * (x * 2.0)).max(0.0).sqrt();
    let edge = smooth(0.0, 0.05, 0.5 - x.abs());
    // Shade just below the end of the tile above.
    let below = y - y.floor();
    let top_reach = 0.32 * (1.0 - (x_up * 2.0) * (x_up * 2.0)).max(0.0).sqrt();
    let shade = if below >= top_reach { 1.0 - smooth(0.0, 0.16, below - top_reach) } else { 0.0 };
    let dirt = fbm(u, v, 24, 24, 3, 192);
    let mix = shade * 0.75 + (1.0 - edge) * 0.6 + (id - 0.5) * 0.4 + (dirt - 0.5) * 0.45 + 0.12;
    t(mix, f * 3.0 + round * 2.0 * edge + dirt * 0.5, (dirt - 0.5) * 0.2)
}

/// The pattern and how strongly its height bends the normal.
pub fn find(name: &str) -> Option<(fn(f32, f32) -> Texel, f32)> {
    Some(match name {
        "wood" => (wood as fn(f32, f32) -> Texel, 0.35),
        "planks" => (planks, 0.45),
        "brick" => (brick, 0.9),
        "tiles" => (tiles, 0.55),
        "concrete" => (concrete, 0.6),
        "stone" => (stone, 0.9),
        "marble" => (marble, 0.0),
        "grain" => (grain, 0.5),
        "brushed" => (brushed, 0.35),
        "fabric" => (fabric, 0.8),
        "leather" => (leather, 0.8),
        "grass" => (grass, 0.7),
        "sand" => (sand, 0.7),
        "rust" => (rust, 0.6),
        "checker" => (checker, 0.0),
        "stripes" => (stripes, 0.0),
        "water" => (water, 1.6),
        "snow" => (snow, 0.8),
        "bark" => (bark, 0.8),
        "roof" => (roof, 1.0),
        _ => return None,
    })
}
