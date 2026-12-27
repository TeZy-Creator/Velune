//! ms per frame for 500 objects of 1000 triangles with a moving camera, then with everything moving and 20 rigged figures. Pick the GPU with `VELUNE_GPU=<part of its name>`.

use std::f32::consts::{PI, TAU};
use std::time::Instant;

use velune_render::{Camera, Clip, Group, Headless, MeshData, Quality, Scene, Vertex};
use glam::{Mat4, Vec3};
use serde_json::json;

/// 1000 triangles.
fn sphere() -> MeshData {
    let (around, down) = (25u32, 20u32);
    let mut m = MeshData::default();
    for j in 0..=down {
        let t = PI * j as f32 / down as f32;
        for i in 0..=around {
            let a = TAU * i as f32 / around as f32;
            let p = Vec3::new(t.sin() * a.cos(), t.sin() * a.sin(), -t.cos());
            m.source.push(m.vertices.len() as u32);
            m.vertices.push(Vertex::new(p, p));
        }
    }
    let at = |i: u32, j: u32| j * (around + 1) + i;
    for j in 0..down {
        for i in 0..around {
            m.indices.extend([at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
            m.faces.extend([j * around + i; 2]);
        }
    }
    m.groups.push(Group { first_index: 0, index_count: m.indices.len() as u32, material_slot: 0 });
    m
}

fn main() -> anyhow::Result<()> {
    let width: u32 = std::env::var("BENCH_WIDTH").ok().and_then(|w| w.parse().ok()).unwrap_or(1280);
    let height = width * 9 / 16;
    let mut h = Headless::new()?;
    h.set_mesh("s", &sphere());
    let objects: Vec<_> = (0..500)
        .map(|i| {
            let at = Vec3::new((i % 25) as f32 - 12.0, (i / 25) as f32 - 9.5, 0.45);
            let m = Mat4::from_translation(at) * Mat4::from_scale(Vec3::splat(0.4));
            json!({"id": i.to_string(), "mesh": "s", "matrix": m.to_cols_array().to_vec(), "materials": [(["a", "b", "c"][i % 3])]})
        })
        .collect();
    let sun = Mat4::from_rotation_x(0.7) * Mat4::from_rotation_y(0.4);
    let scene: Scene = serde_json::from_value(json!({
        "objects": objects,
        "materials": {
            "a": {"color": "#b05030", "texture": "brick"},
            "b": {"color": "#c0c4c8", "metallic": 1.0, "roughness": 0.3},
            "c": {"color": "#4070c0", "clearcoat": 1.0},
        },
        "lights": [{"kind": "sun", "matrix": sun.to_cols_array().to_vec()}],
        "options": {"grid": true},
    }))?;
    println!("{}", h.adapter());
    let camera = |frame: u32| {
        let a = frame as f32 * 0.02;
        Camera { eye: [22.0 * a.sin(), -22.0 * a.cos(), 16.0], ..Default::default() }
    };
    for quality in [Quality::Low, Quality::Medium, Quality::High] {
        let mut s = scene.clone();
        s.options.quality = quality;
        h.renderer.set_scene(s);
        measure(&mut h, &format!("{quality:?}"), |h, i| h.draw(&camera(i), width, height))?;
    }

    // Everything moves in every frame, so nothing (draw lists, shadow maps) can be kept.
    let mut figure = sphere();
    figure.skin = figure.vertices.iter().map(|v| [[((v.pos[2] + 1.0) * 9.9) as u8, 20, 0, 0], [200, 55, 0, 0]]).collect();
    h.set_mesh("f", &figure);
    let bones = 21;
    let shape = |key: &str, m: &str| json!([{"key": key, "materials": [m], "two_sided": false}]);
    let mut moving = vec![];
    for (i, o) in scene.objects.iter().enumerate() {
        let figure = i % 25 == 12;
        let own = if figure { bones } else { 0 };
        moving.push(json!({"id": o.id, "matrix": o.matrix, "bones": vec![o.matrix; own], "path": i, "bone_paths": vec![i; own], "shown": null,
            "visible": true, "shapes": shape(if figure { "f" } else { "s" }, ["a", "b", "c"][i % 3]), "picks": null}));
    }
    let head = json!({"fps": 1.0, "frames": 2, "objects": moving, "lights": [{"kind": "sun", "matrix": sun.to_cols_array().to_vec()}], "suns": null, "moved_lights": [],
        "cameras": [], "materials": scene.materials, "material_series": {}, "environment": {}, "environment_series": null});
    let mut text = head.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut bytes = [(text.len() as u32).to_le_bytes().to_vec(), text].concat();
    for o in &scene.objects {
        let m = Mat4::from_cols_array(&o.matrix);
        for m in [m, Mat4::from_translation(Vec3::Z) * m * Mat4::from_rotation_z(1.0)] {
            m.to_cols_array().iter().for_each(|x| bytes.extend(x.to_le_bytes()));
        }
    }
    h.renderer.set_clip(Clip::from_bytes(&bytes)?);
    for quality in [Quality::Low, Quality::Medium, Quality::High] {
        h.renderer.set_quality(quality);
        measure(&mut h, &format!("playing, {quality:?}"), |h, i| {
            h.renderer.seek((i % 120) as f32 / 120.0, None);
            h.draw(&camera(i), width, height)
        })?;
    }
    let start = Instant::now();
    (0..1000).for_each(|i| _ = h.renderer.seek(i as f32 / 1000.0, None));
    println!("seek alone: {:.3} ms", start.elapsed().as_secs_f64());
    Ok(())
}

fn measure(h: &mut Headless, name: &str, mut frame: impl FnMut(&mut Headless, u32) -> anyhow::Result<()>) -> anyhow::Result<()> {
    for i in 0..20 {
        frame(h, i)?;
    }
    let mut times = vec![];
    for i in 20..120 {
        let start = Instant::now();
        frame(h, i)?;
        times.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    let stats = h.renderer.stats();
    println!("{name}: median {:.1} ms, 90th {:.1} ms ({} draws, {} triangles)", times[50], times[90], stats.draws, stats.triangles);
    Ok(())
}
