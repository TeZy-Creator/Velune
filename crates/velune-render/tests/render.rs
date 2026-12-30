use std::f32::consts::{PI, TAU};

use velune_render::{Camera, Group, Headless, Highlight, MeshData, Scene, Vertex};
use glam::{Mat4, Quat, Vec3};
use serde_json::{Value, json};

const BG: [u8; 3] = [0x1b, 0x1c, 0x1e];
const SIZE: u32 = 200;

/// Polygons with CCW winding seen from outside; `smooth` uses the radial direction as normal.
fn mesh(points: &[Vec3], faces: &[Vec<u32>], smooth: bool) -> MeshData {
    let mut m = MeshData::default();
    let mut seen = std::collections::HashSet::new();
    for (face, f) in faces.iter().enumerate() {
        let p = |i: u32| points[i as usize];
        let flat = (p(f[1]) - p(f[0])).cross(p(f[2]) - p(f[0])).normalize_or_zero();
        let first = m.vertices.len() as u32;
        m.vertices.extend(f.iter().map(|&i| Vertex::new(p(i), if smooth { p(i).normalize() } else { flat })));
        m.source.extend(f);
        for k in 1..f.len() as u32 - 1 {
            m.indices.extend([first, first + k, first + k + 1]);
            m.faces.push(face as u32);
        }
        for k in 0..f.len() {
            let (a, b) = (f[k], f[(k + 1) % f.len()]);
            if seen.insert((a.min(b), a.max(b))) {
                m.edges.push([first + k as u32, first + ((k + 1) % f.len()) as u32]);
            }
        }
    }
    m.groups.push(Group { first_index: 0, index_count: m.indices.len() as u32, material_slot: 0 });
    m
}

/// Size 2. Vertex bit 0/1/2 is +x/+y/+z. Faces: -x +x -y +y -z +z.
fn cube() -> MeshData {
    let points: Vec<Vec3> = (0..8)
        .map(|i| Vec3::new((i & 1) as f32, ((i >> 1) & 1) as f32, ((i >> 2) & 1) as f32) * 2.0 - 1.0)
        .collect();
    let faces = [[0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4], [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6]];
    mesh(&points, &faces.map(|f| f.to_vec()), false)
}

fn sphere(around: u32, down: u32) -> MeshData {
    let mut points = vec![];
    for j in 0..=down {
        let t = PI * j as f32 / down as f32;
        for i in 0..around {
            let a = TAU * i as f32 / around as f32;
            points.push(Vec3::new(t.sin() * a.cos(), t.sin() * a.sin(), -t.cos()));
        }
    }
    let at = |i: u32, j: u32| j * around + i % around;
    let faces: Vec<Vec<u32>> = (0..down)
        .flat_map(|j| (0..around).map(move |i| (i, j)))
        .map(|(i, j)| match j {
            0 => vec![at(i, 0), at(i + 1, 1), at(i, 1)],
            j if j == down - 1 => vec![at(i, j), at(i + 1, j), at(i, j + 1)],
            j => vec![at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)],
        })
        .collect();
    mesh(&points, &faces, true)
}

fn torus() -> MeshData {
    let (n, k) = (64, 24);
    let mut m = MeshData::default();
    let at = |i: u32, j: u32| {
        let (a, b) = (TAU * i as f32 / n as f32, TAU * j as f32 / k as f32);
        let ring = Vec3::new(a.cos(), a.sin(), 0.0);
        let normal = ring * b.cos() + Vec3::Z * b.sin();
        (ring + normal * 0.35, normal)
    };
    for i in 0..n {
        for j in 0..k {
            let (p, normal) = at(i, j);
            m.source.push(m.vertices.len() as u32);
            m.vertices.push(Vertex::new(p, normal));
            let v = |i: u32, j: u32| (i % n) * k + j % k;
            m.indices.extend([v(i, j), v(i + 1, j), v(i + 1, j + 1), v(i, j), v(i + 1, j + 1), v(i, j + 1)]);
            m.faces.extend([i * k + j; 2]);
        }
    }
    m.groups.push(Group { first_index: 0, index_count: m.indices.len() as u32, material_slot: 0 });
    m
}

fn matrix(at: [f32; 3], scale: [f32; 3]) -> Vec<f32> {
    (Mat4::from_translation(at.into()) * Mat4::from_scale(scale.into())).to_cols_array().to_vec()
}

fn object(id: &str, mesh: &str, at: [f32; 3], scale: f32, material: &str) -> Value {
    json!({"id": id, "mesh": mesh, "matrix": matrix(at, [scale; 3]), "materials": [material]})
}

/// A sun shining from `toward`.
fn sun(toward: [f32; 3], color: &str, intensity: f32) -> Value {
    let m = Mat4::from_quat(Quat::from_rotation_arc(Vec3::Z, Vec3::from(toward).normalize()));
    json!({"kind": "sun", "color": color, "intensity": intensity, "matrix": m.to_cols_array().to_vec()})
}

/// Scenes without lights or environment get a key and a fill sun on a dark flat background.
fn scene(mut v: Value) -> Scene {
    let o = v.as_object_mut().unwrap();
    o.entry("lights").or_insert_with(|| {
        json!([sun([-0.45, -0.6, 0.66], "#fffaf3", 2.8), sun([0.8, 0.15, 0.3], "#e1e9ff", 0.7)])
    });
    o.entry("environment").or_insert_with(|| json!({"background": "#1b1c1e"}));
    serde_json::from_value(v).unwrap()
}

fn one_cube(material: Value, object: Value) -> Scene {
    let mut o = json!({"id": "c", "mesh": "cube", "materials": ["m"]});
    o.as_object_mut().unwrap().extend(object.as_object().unwrap().clone());
    scene(json!({"objects": [o], "materials": {"m": material}, "options": {"grid": false}}))
}

fn camera(eye: [f32; 3]) -> Camera {
    Camera { eye, ..Default::default() }
}

fn gpu() -> Option<Headless> {
    match Headless::new() {
        Ok(mut h) => {
            h.set_mesh("cube", &cube());
            h.set_mesh("sphere", &sphere(48, 24));
            h.set_mesh("torus", &torus());
            h.set_mesh("globe", &sphere(16, 10));
            Some(h)
        }
        Err(e) => {
            eprintln!("skipping: no GPU adapter ({e})");
            None
        }
    }
}

struct Image {
    pixels: Vec<u8>,
    width: u32,
    height: u32,
}

impl Image {
    fn new(h: &mut Headless, s: &Scene, c: &Camera) -> Self {
        Image { pixels: h.render(s, c, SIZE, SIZE).unwrap(), width: SIZE, height: SIZE }
    }
    fn at(&self, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * self.width + x) * 4) as usize;
        self.pixels[i..i + 3].try_into().unwrap()
    }
    fn at_world(&self, c: &Camera, p: [f32; 3]) -> [u8; 3] {
        let q = c.view_proj(self.width, self.height, None).project_point3(p.into());
        self.at(((q.x + 1.0) * 0.5 * self.width as f32) as u32, ((1.0 - q.y) * 0.5 * self.height as f32) as u32)
    }
    fn count(&self, f: impl Fn([u8; 3]) -> bool) -> usize {
        self.pixels.chunks(4).filter(|p| f([p[0], p[1], p[2]])).count()
    }
}

fn close(a: [u8; 3], b: [u8; 3], tolerance: i32) -> bool {
    a.iter().zip(b).all(|(&a, b)| (a as i32 - b as i32).abs() <= tolerance)
}

fn luma(p: [u8; 3]) -> i32 {
    (p[0] as i32 * 3 + p[1] as i32 * 6 + p[2] as i32) / 10
}

fn is_accent(p: [u8; 3]) -> bool {
    close(p, [0xff, 0x7a, 0x1a], 30)
}

#[test]
fn background_object_and_red_material() {
    let Some(mut h) = gpu() else { return };
    let c = camera([4.0, -6.0, 3.0]);
    let img = Image::new(&mut h, &one_cube(json!({}), json!({})), &c);
    assert!(close(img.at(2, 2), BG, 1), "corner {:?}", img.at(2, 2));
    assert!(luma(img.at(100, 100)) > luma(BG) + 40, "centre {:?}", img.at(100, 100));

    let img = Image::new(&mut h, &one_cube(json!({"color": "#cc1010"}), json!({})), &c);
    let [r, g, b] = img.at(100, 100);
    assert!(r > 90 && r as i32 > 2 * g as i32 && r as i32 > 2 * b as i32, "{r} {g} {b}");
}

#[test]
fn shadow_side_and_cast_shadow_are_darker() {
    let Some(mut h) = gpu() else { return };
    // The key light comes from -x -y +z.
    let c = camera([5.0, -6.0, 4.0]);
    let img = Image::new(&mut h, &one_cube(json!({}), json!({})), &c);
    let lit = img.at_world(&c, [0.0, -1.0, 0.0]);
    let shaded = img.at_world(&c, [1.0, 0.0, 0.0]);
    assert!(luma(lit) > luma(shaded) + 25, "lit {lit:?} shaded {shaded:?}");

    let s = scene(json!({
        "objects": [
            {"id": "floor", "mesh": "cube", "matrix": matrix([0.0, 0.0, -0.1], [5.0, 5.0, 0.1])},
            {"id": "box", "mesh": "cube", "matrix": matrix([0.0, 0.0, 2.0], [0.7; 3])},
        ],
        "lights": [{"kind": "sun"}],
        "environment": {"background": "#1b1c1e", "ao": 0.0},
        "options": {"grid": false},
    }));
    // A sun with the identity matrix shines straight down.
    let c = camera([6.0, -8.0, 6.0]);
    let img = Image::new(&mut h, &s, &c);
    let (under, open) = (img.at_world(&c, [0.0, 0.0, 0.0]), img.at_world(&c, [2.5, -2.5, 0.0]));
    assert!(luma(open) > luma(under) + 40, "open {open:?} under {under:?}");
    // No acne: an evenly lit patch is flat.
    let patch: Vec<i32> = (0..40).map(|i| luma(img.at_world(&c, [1.5 + 0.04 * i as f32, -2.0, 0.0]))).collect();
    assert!(patch.iter().max().unwrap() - patch.iter().min().unwrap() <= 6, "{patch:?}");
}

#[test]
fn point_and_spot_lights() {
    let Some(mut h) = gpu() else { return };
    let c = camera([0.0, -6.0, 2.0]);
    for kind in ["point", "spot"] {
        let mut at = |intensity: f32| {
            let s = scene(json!({
                "objects": [{"id": "c", "mesh": "cube"}],
                "lights": [{"kind": kind, "intensity": intensity, "matrix": matrix([0.0, 0.0, 3.0], [1.0; 3])}],
                "options": {"grid": false},
            }));
            luma(Image::new(&mut h, &s, &c).at_world(&c, [0.0, 0.0, 1.0]))
        };
        assert!(at(30.0) > at(0.0) + 40, "{kind}");
    }
}

#[test]
fn selected_edges_use_the_accent() {
    let Some(mut h) = gpu() else { return };
    let c = camera([4.0, -6.0, 3.0]);
    let plain = Image::new(&mut h, &one_cube(json!({}), json!({})), &c);
    assert_eq!(plain.count(is_accent), 0);
    let selected = Image::new(&mut h, &one_cube(json!({}), json!({"selected": true})), &c);
    assert!(selected.count(is_accent) > 200, "{}", selected.count(is_accent));
    // Silhouette and front edges show, hidden ones do not.
    assert!(is_accent(selected.at_world(&c, [1.0, -1.0, 0.0])));
    assert!(!is_accent(selected.at_world(&c, [-1.0, 1.0, -0.5])));
}

#[test]
fn transparency_ghost_wireframe_and_back_faces() {
    let Some(mut h) = gpu() else { return };
    let c = camera([4.0, -6.0, 3.0]);
    let red = json!({"color": "#d02020"});
    let solid = Image::new(&mut h, &one_cube(red.clone(), json!({})), &c).at(100, 100);
    let glass = Image::new(&mut h, &one_cube(json!({"color": "#d02020", "opacity": 0.3}), json!({})), &c).at(100, 100);
    assert!(glass[0] < solid[0] && glass[0] > BG[0] + 10, "solid {solid:?} glass {glass:?}");

    let ghost = Image::new(&mut h, &one_cube(json!({}), json!({"ghost": true})), &c).at(100, 100);
    assert!(ghost[0] > ghost[1] && ghost[1] > ghost[2] && ghost[0] > 60, "{ghost:?}");

    let mut wire = one_cube(json!({}), json!({}));
    wire.options.wireframe = true;
    let img = Image::new(&mut h, &wire, &c);
    let edge = img.at_world(&c, [1.0, -1.0, 0.0]);
    assert!(luma(edge) > 100, "{edge:?}");
    // The faces are only a faint fill.
    let bright = |i: &Image| i.count(|p| luma(p) > 100);
    let solid_bright = bright(&Image::new(&mut h, &one_cube(json!({}), json!({})), &c));
    assert!(bright(&img) * 4 < solid_bright, "{} {solid_bright}", bright(&img));

    // Inside out: the same cube with every triangle reversed.
    let mut inside_out = cube();
    for t in inside_out.indices.chunks_mut(3) {
        t.swap(1, 2);
    }
    h.set_mesh("cube", &inside_out);
    let back = Image::new(&mut h, &one_cube(json!({}), json!({})), &c).at(100, 100);
    assert!(back[0] > back[1] + 15 && luma(back) < 110, "{back:?}");
    let sheet = Image::new(&mut h, &one_cube(json!({}), json!({"two_sided": true})), &c).at(100, 100);
    assert!(close(sheet, [sheet[1]; 3], 15), "{sheet:?}");
    // A mirrored transform is not a flipped normal.
    h.set_mesh("cube", &cube());
    let mirrored = json!({"matrix": matrix([0.0; 3], [-1.0, 1.0, 1.0])});
    let m = Image::new(&mut h, &one_cube(json!({}), mirrored), &c).at(100, 100);
    assert!(close(m, [m[1], m[1], m[1]], 15) && luma(m) > 80, "{m:?}");
}

#[test]
fn ortho_keeps_sizes() {
    let Some(mut h) = gpu() else { return };
    let c = Camera { eye: [0.0, -10.0, 0.0], ortho: Some(4.0), ..Default::default() };
    let img = Image::new(&mut h, &one_cube(json!({}), json!({})), &c);
    // A 2 m cube in a 4 m view covers pixels 50..150.
    assert!(!close(img.at(53, 100), BG, 3) && close(img.at(46, 100), BG, 1));
    assert!(!close(img.at(100, 147), BG, 3) && close(img.at(100, 154), BG, 1));
}

#[test]
fn looking_straight_down_works() {
    let Some(mut h) = gpu() else { return };
    let img = Image::new(&mut h, &one_cube(json!({}), json!({})), &camera([0.0, 0.0, 8.0]));
    assert!(luma(img.at(100, 100)) > luma(BG) + 40);
}

#[test]
fn highlight_faces_edges_and_points() {
    let Some(mut h) = gpu() else { return };
    let c = camera([4.0, -6.0, 3.0]);
    let s = one_cube(json!({}), json!({}));
    let plain = Image::new(&mut h, &s, &c);
    let front = [0.0, -1.0, 0.0];
    let highlight = |v: Value| serde_json::from_value::<Highlight>(v).unwrap();
    h.set_highlight(highlight(json!({"faces": [{"object": "c", "faces": [2]}]})));
    let p = Image::new(&mut h, &s, &c).at_world(&c, front);
    let q = plain.at_world(&c, front);
    assert!(p[0] as i32 - p[2] as i32 > q[0] as i32 - q[2] as i32 + 40, "{p:?} {q:?}");
    h.set_highlight(highlight(json!({
        "edges": [{"object": "c", "edges": [[1, 0]]}],
        "verts": [{"object": "c", "points": [[1.0, -1.0, 1.0]]}],
    })));
    let img = Image::new(&mut h, &s, &c);
    assert!(is_accent(img.at_world(&c, [0.0, -1.0, -1.0])));
    assert!(is_accent(img.at_world(&c, [1.0, -1.0, 1.0])));
    h.set_highlight(highlight(json!({"hover": {"object": "c", "edges": [[0, 1]]}})));
    let p = Image::new(&mut h, &s, &c).at_world(&c, [0.0, -1.0, -1.0]);
    assert!(close(p, [0xff, 0xb0, 0x70], 30), "{p:?}");
}

/// What the core writes, the renderer reads: corners in two bytes or four, and liquids without what nobody asks for.
#[test]
fn meshes_of_the_core_arrive_whole() {
    use velune_core::session::{Actor, Session};
    for (segments, narrow) in [(17, true), (400, false)] {
        let mut s = Session::default();
        s.call(&Actor::Human, "apply", json!({"commands": [{"cmd": "add_object", "id": "a", "nodes": [{"op": "sphere", "radius": 1, "segments": segments, "rings": segments / 2}]}]})).unwrap();
        let v = s.view(None, None).unwrap();
        let mut shape = s.mesh(v["objects"][0]["mesh"].as_str().unwrap()).unwrap();
        let dry = MeshData::from_bytes(&shape.bytes()).unwrap();
        assert_eq!(dry.vertices.len() <= 65536, narrow);
        assert!(dry.indices.len() == dry.faces.len() * 3 && dry.source.len() == dry.vertices.len() && !dry.edges.is_empty());
        assert_eq!(MeshData::from_bytes(&dry.to_bytes()).unwrap(), dry);
        shape.wet = true;
        let wet = MeshData::from_bytes(&shape.bytes()).unwrap();
        assert_eq!((wet.indices.len(), wet.faces.len(), wet.source.len(), wet.edges.len()), (dry.indices.len(), 0, 0, 0));
        let far = wet.vertices.iter().map(|v| (Vec3::from(v.pos).length() - 1.0).abs()).fold(0.0, f32::max);
        assert!(far < 1e-3, "{far}");
        // A liquid can still be clicked.
        let Some(mut h) = gpu() else { return };
        h.set_mesh("w", &wet);
        let c = Camera { eye: [0.0, -5.0, 0.0], ..Default::default() };
        h.render(&scene(json!({"objects": [{"id": "w", "mesh": "w"}]})), &c, SIZE, SIZE).unwrap();
        assert_eq!(h.pick(&c, SIZE, SIZE, 100.0, 100.0, 5.0).unwrap().object, "w");
    }
}

#[test]
fn bytes_round_trip_and_reject_garbage() {
    let m = cube();
    let bytes = m.to_bytes();
    let indices = 24 + 24 * 16;
    let groups = indices + 36 * 4 + 12 * 4;
    assert_eq!(bytes.len(), groups + 12 + 24 * 4 + 12 * 8);
    assert_eq!(MeshData::from_bytes(&bytes).unwrap(), m);
    // Unaligned input.
    let shifted = [&[0u8], &bytes[..]].concat();
    assert_eq!(MeshData::from_bytes(&shifted[1..]).unwrap(), m);

    assert!(MeshData::from_bytes(&[]).is_err());
    assert!(MeshData::from_bytes(&bytes[..bytes.len() - 1]).is_err());
    assert!(MeshData::from_bytes(&[&bytes[..], &[0]].concat()).is_err());
    let patched = |at: usize, value: u32| {
        let mut b = bytes.clone();
        b[at..at + 4].copy_from_slice(&value.to_le_bytes());
        MeshData::from_bytes(&b)
    };
    assert!(patched(0, 7).is_err(), "magic");
    assert!(patched(4, u32::MAX).is_err(), "vertex count");
    assert!(patched(8, 35).is_err(), "index count");
    assert!(patched(indices, 24).is_err(), "index range");
    assert!(patched(groups + 4, 99).is_err(), "group range");
    assert!(patched(24, f32::NAN.to_bits()).is_err(), "NaN");

    assert!(serde_json::from_value::<Scene>(json!({"materials": {"m": {"color": "red"}}})).is_err());
}

#[test]
fn picking() {
    let Some(mut h) = gpu() else { return };
    let c = camera([0.0, -8.0, 0.0]);
    let s = scene(json!({"objects": [
        {"id": "ghost", "mesh": "cube", "matrix": matrix([0.0, -3.0, 0.0], [1.0; 3]), "ghost": true},
        {"id": "far", "mesh": "cube", "matrix": matrix([0.0, 5.0, 0.0], [1.0; 3])},
        {"id": "c", "mesh": "cube"},
    ]}));
    h.render(&s, &c, SIZE, SIZE).unwrap();
    let pixel = |p: [f32; 3]| {
        let q = c.view_proj(SIZE, SIZE, None).project_point3(p.into());
        ((q.x + 1.0) * 100.0, (1.0 - q.y) * 100.0)
    };
    let pick = |p: [f32; 3]| {
        let (x, y) = pixel(p);
        h.pick(&c, SIZE, SIZE, x, y, 6.0)
    };

    let hit = pick([0.2, -1.0, 0.1]).unwrap();
    assert_eq!((hit.object.as_str(), hit.face, hit.edge, hit.vertex), ("c", 2, None, None));
    assert!(Vec3::from(hit.point).distance(Vec3::new(0.2, -1.0, 0.1)) < 1e-3, "{:?}", hit.point);
    assert!(Vec3::from(hit.normal).distance(Vec3::NEG_Y) < 1e-5);
    assert!((hit.distance - 7.0).abs() < 0.01);

    let hit = pick([0.0, -1.0, -0.97]).unwrap();
    assert_eq!((hit.face, hit.edge.map(|mut e| { e.sort(); e }), hit.vertex), (2, Some([0, 1]), None));
    assert_eq!(pick([0.97, -1.0, 0.97]).unwrap().vertex, Some(5));
    assert!(h.pick(&c, SIZE, SIZE, 3.0, 3.0, 6.0).is_none());

    // Ortho rays too.
    let o = Camera { ortho: Some(4.0), ..c.clone() };
    assert_eq!(h.pick(&o, SIZE, SIZE, 100.0, 100.0, 6.0).unwrap().object, "c");
}

#[test]
fn picking_a_big_mesh_is_quick() {
    let Some(mut h) = gpu() else { return };
    let big = sphere(512, 512);
    assert!(big.indices.len() / 3 > 500_000);
    h.set_mesh("big", &big);
    let c = camera([0.0, -4.0, 1.0]);
    let s = scene(json!({"objects": [{"id": "s", "mesh": "big"}]}));
    h.render(&s, &c, SIZE, SIZE).unwrap();
    let time = |label: &str| {
        let start = std::time::Instant::now();
        assert!(h.pick(&c, SIZE, SIZE, 100.0, 100.0, 6.0).is_some());
        eprintln!("{label} pick over {} triangles: {:?}", big.indices.len() / 3, start.elapsed());
    };
    time("first");
    time("second");
}

fn showcase() -> Scene {
    let mat = |color: &str, metallic: f32, roughness: f32| json!({"color": color, "metallic": metallic, "roughness": roughness});
    let mut ghost = object("ghost", "cube", [3.2, -1.6, 0.6], 0.6, "red");
    ghost["ghost"] = true.into();
    scene(json!({
        "objects": [
            {"id": "floor", "mesh": "cube", "matrix": matrix([0.0, 0.3, -0.1], [4.6, 3.4, 0.1]), "materials": ["floor"]},
            object("steel", "sphere", [-2.6, 0.2, 1.0], 1.0, "steel"),
            object("gold", "torus", [-0.1, -1.4, 0.35], 1.0, "gold"),
            object("red", "cube", [0.3, 1.3, 0.8], 0.8, "red"),
            object("glass", "sphere", [1.9, -1.0, 0.8], 0.8, "glass"),
            object("rough", "sphere", [3.0, 1.4, 0.8], 0.8, "copper"),
            object("glow", "sphere", [-1.3, 2.4, 0.4], 0.4, "glow"),
            ghost,
        ],
        "materials": {
            "floor": mat("#8d8a86", 0.0, 0.8),
            "steel": mat("#cccccc", 1.0, 0.18),
            "gold": mat("#e8b54a", 1.0, 0.3),
            "red": mat("#c8332b", 0.0, 0.4),
            "copper": mat("#c87f5a", 1.0, 0.55),
            "glass": {"color": "#4f9fe0", "roughness": 0.05, "opacity": 0.35},
            "glow": {"color": "#102010", "emissive": "#50ff90", "emissive_strength": 2.0},
        },
    }))
}

#[test]
fn save_pictures() {
    let Some(mut h) = gpu() else { return };
    let dir = std::env::var("FORMA_RENDERS").map(std::path::PathBuf::from).unwrap_or_else(|_| env!("CARGO_TARGET_TMPDIR").into());
    std::fs::create_dir_all(&dir).unwrap();
    let mut save = |name: &str, s: &Scene, c: &Camera, highlight: Value| {
        h.set_highlight(serde_json::from_value(highlight).unwrap());
        let pixels = h.render(s, c, 1200, 800).unwrap();
        image::save_buffer(dir.join(name), &pixels, 1200, 800, image::ExtendedColorType::Rgba8).unwrap();
    };
    let s = showcase();
    let c = Camera { eye: [3.5, -10.0, 5.5], target: [0.2, 0.0, 0.5], ..Default::default() };
    save("showcase.png", &s, &c, json!({}));

    let mut edited = s.clone();
    edited.options.edges = true;
    edited.objects[3].selected = true;
    edited.objects[1].mesh = "globe".into();
    save(
        "editing.png",
        &edited,
        &c,
        json!({
            "faces": [{"object": "steel", "faces": [76, 77, 78, 92, 93, 94]}],
            "edges": [{"object": "red", "edges": [[4, 5], [5, 7]]}],
            "verts": [{"object": "red", "points": [[1, -1, 1], [-1, -1, 1]]}],
            "hover": {"object": "floor", "faces": [5]},
        }),
    );
    let mut wire = s.clone();
    wire.options.wireframe = true;
    save("wireframe.png", &wire, &c, json!({}));
    let top = Camera { eye: [0.0, 0.0, 10.0], ortho: Some(9.0), ..Default::default() };
    save("top_ortho.png", &s, &top, json!({}));
    let low = Camera { eye: [-9.0, -3.0, 1.6], target: [0.0, 0.0, 0.6], ..Default::default() };
    save("low.png", &s, &low, json!({}));
    let far = Camera { eye: [40.0, -55.0, 30.0], ..Default::default() };
    save("grid_far.png", &s, &far, json!({}));
    eprintln!("pictures in {}", dir.display());
}

fn environment(extra: Value) -> Value {
    let mut e = json!({"background": "#1b1c1e"});
    e.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    e
}

#[test]
fn textured_material_shows_both_colours() {
    let Some(mut h) = gpu() else { return };
    let c = camera([0.0, -5.0, 0.0]);
    let material = json!({"color": "#d01010", "color2": "#1010d0", "texture": "checker", "texture_scale": 2.0});
    let img = Image::new(&mut h, &one_cube(material, json!({})), &c);
    assert!(img.count(|p| p[0] > 80 && p[2] < 60) > 1000 && img.count(|p| p[2] > 80 && p[0] < 60) > 1000);
    // Every name draws, and an unknown one is like none.
    let plain = Image::new(&mut h, &one_cube(json!({}), json!({})), &c).pixels;
    assert_eq!(Image::new(&mut h, &one_cube(json!({"texture": "plaid"}), json!({})), &c).pixels, plain);
    for name in velune_texture::NAMES {
        let s = one_cube(json!({"texture": name, "color2": "#000000"}), json!({}));
        assert_ne!(Image::new(&mut h, &s, &c).pixels, plain, "{name}");
    }
}

#[test]
fn image_textures() {
    let Some(mut h) = gpu() else { return };
    let c = camera([0.0, -5.0, 0.0]);
    assert!(!h.renderer.set_image("bad", 2, 2, &[0; 3]));
    assert!(h.renderer.set_image("green", 2, 2, &[0, 200, 0, 255].repeat(4)));
    let [r, g, b] = Image::new(&mut h, &one_cube(json!({"texture": "image:green"}), json!({})), &c).at(100, 100);
    assert!(g > 100 && g as i32 > r as i32 + 70 && g as i32 > b as i32 + 70, "{r} {g} {b}");
}

#[test]
fn occlusion_darkens_a_crevice() {
    let Some(mut h) = gpu() else { return };
    let c = camera([0.0, -5.0, 4.0]);
    let at = |h: &mut Headless, ao: f32| {
        let s = scene(json!({
            "objects": [
                {"id": "floor", "mesh": "cube", "matrix": matrix([0.0, 0.0, -0.1], [4.0, 4.0, 0.1])},
                {"id": "wall", "mesh": "cube", "matrix": matrix([0.0, 1.0, 1.0], [2.0, 0.2, 1.0])},
            ],
            "lights": [],
            "environment": environment(json!({"ao": ao})),
            "options": {"grid": false},
        }));
        let img = Image::new(h, &s, &c);
        (luma(img.at_world(&c, [0.0, 0.72, 0.0])), luma(img.at_world(&c, [0.0, -2.0, 0.0])))
    };
    let (off, on) = (at(&mut h, 0.0), at(&mut h, 1.0));
    assert!(on.0 < off.0 - 12, "crevice {off:?} {on:?}");
    assert!((on.1 - off.1).abs() < 5, "open floor {off:?} {on:?}");
}

#[test]
fn bloom_spreads_around_an_emissive_object() {
    let Some(mut h) = gpu() else { return };
    let c = camera([0.0, -8.0, 0.0]);
    let at = |h: &mut Headless, bloom: f32| {
        let mut s = one_cube(json!({"emissive": "#ffffff", "emissive_strength": 8.0}), json!({}));
        s.environment.bloom = bloom;
        Image::new(h, &s, &c).at_world(&c, [1.35, -1.0, 0.0])
    };
    let (off, on) = (at(&mut h, 0.0), at(&mut h, 1.0));
    assert!(close(off, BG, 2) && luma(on) > luma(off) + 15, "{off:?} {on:?}");
}

#[test]
fn fog_and_sky() {
    let Some(mut h) = gpu() else { return };
    let c = camera([0.0, -40.0, 4.0]);
    let env = json!({"sky": "#2040ff", "horizon": "#e0a060", "ground": "#203010"});
    let s = scene(json!({"objects": [{"id": "c", "mesh": "cube"}], "environment": env, "options": {"grid": false}}));
    let img = Image::new(&mut h, &s, &c);
    let (top, bottom) = (img.at(100, 2), img.at(100, 197));
    assert!(top[2] as i32 > top[0] as i32 + 40, "sky {top:?}");
    assert!(bottom[1] > bottom[2] && luma(bottom) < luma(top), "ground {bottom:?}");
    let clear = img.at(100, 100);
    let mut foggy = s.clone();
    foggy.environment.fog = 1.0;
    let fogged = Image::new(&mut h, &foggy, &c);
    let (cube, horizon) = (fogged.at(100, 100), fogged.at(3, 72));
    assert!(close(cube, horizon, 14) && !close(clear, horizon, 20), "{clear:?} {cube:?} {horizon:?}");
}

#[test]
fn depth_of_field_blurs_what_is_out_of_focus() {
    let Some(mut h) = gpu() else { return };
    let s = scene(json!({"objects": [{"id": "c", "mesh": "cube"}], "options": {"grid": false}}));
    let sharp = camera([0.0, -5.0, 0.0]);
    // Pixels between the background and the face: a sharp edge has few of them.
    let soft = |h: &mut Headless, c: &Camera| {
        let img = Image::new(h, &s, c);
        let (bg, face) = (luma(BG), luma(img.at(100, 100)));
        (20..90).filter(|&x| { let l = luma(img.at(x, 100)); l > bg + 8 && l < face - 8 }).count()
    };
    let a = soft(&mut h, &sharp);
    let b = soft(&mut h, &Camera { aperture: 2.0, focus: Some(50.0), ..sharp.clone() });
    let c = soft(&mut h, &Camera { aperture: 2.0, focus: Some(4.0), ..sharp.clone() });
    assert!(b > a + 3 && c <= a + 2, "sharp {a} blurred {b} focused {c}");
}

#[test]
fn every_quality_works_and_switches() {
    let Some(mut h) = gpu() else { return };
    let c = camera([4.0, -6.0, 3.0]);
    for q in ["low", "medium", "high", "low"] {
        let mut s = one_cube(json!({"color": "#cc1010", "texture": "brick"}), json!({"selected": true}));
        s.options.quality = serde_json::from_value(q.into()).unwrap();
        let img = Image::new(&mut h, &s, &c);
        assert!(close(img.at(2, 2), BG, 2), "{q} {:?}", img.at(2, 2));
        assert!(img.count(is_accent) > 150, "{q}");
        assert!(img.at_world(&c, [0.0, -1.0, 0.0])[0] > 60, "{q}");
    }
    // Without any light there is only the ambient.
    let s = scene(json!({"objects": [{"id": "c", "mesh": "globe"}], "lights": []}));
    assert!(luma(Image::new(&mut h, &s, &c).at(100, 100)) > 0);
}

#[test]
fn spot_lights_cast_shadows() {
    let Some(mut h) = gpu() else { return };
    let c = camera([0.0, -6.0, 6.0]);
    let spot = |x: f32| {
        let m = Mat4::from_translation(Vec3::new(x, 0.0, 4.0));
        json!({"kind": "spot", "intensity": 80.0, "angle": 90.0, "matrix": m.to_cols_array().to_vec()})
    };
    // The second spot takes the last shadow slot.
    for lights in [vec![spot(0.0)], vec![spot(30.0), spot(0.0)]] {
        let s = scene(json!({
            "objects": [
                {"id": "floor", "mesh": "cube", "matrix": matrix([0.0, 0.0, -0.1], [5.0, 5.0, 0.1])},
                {"id": "box", "mesh": "cube", "matrix": matrix([0.0, 0.0, 2.0], [0.5; 3])},
            ],
            "lights": lights,
            "environment": environment(json!({"ao": 0.0})),
            "options": {"grid": false},
        }));
        let img = Image::new(&mut h, &s, &c);
        let (under, open) = (img.at_world(&c, [0.0, 0.0, 0.0]), img.at_world(&c, [1.6, -1.6, 0.0]));
        assert!(luma(open) > luma(under) + 40, "open {open:?} under {under:?}");
    }
}

#[test]
fn overlays_are_not_affected_by_effects() {
    let Some(mut h) = gpu() else { return };
    let c = Camera { aperture: 2.0, focus: Some(100.0), ..camera([4.0, -6.0, 3.0]) };
    let s = scene(json!({
        "objects": [{"id": "c", "mesh": "cube", "selected": true}],
        "environment": environment(json!({"fog": 2.0, "bloom": 1.0, "ao": 1.0, "exposure": 0.1})),
    }));
    let img = Image::new(&mut h, &s, &c);
    let p = img.at_world(&c, [1.0, -1.0, 0.0]);
    assert!(close(p, [0xff, 0x7a, 0x1a], 6), "{p:?}");
}

/// All patterns, repeated twice each way so that seams would show, lit from the top left.
#[test]
fn save_texture_sheet() {
    let colours: [([f32; 3], [f32; 3]); 20] = [
        ([170., 115., 65.], [85., 50., 25.]), ([180., 125., 75.], [50., 30., 15.]), ([160., 70., 50.], [200., 190., 175.]),
        ([215., 210., 200.], [110., 110., 105.]), ([160., 158., 152.], [90., 88., 85.]), ([150., 140., 125.], [70., 66., 60.]),
        ([232., 230., 225.], [90., 95., 105.]), ([190., 180., 165.], [120., 110., 100.]), ([195., 197., 200.], [140., 142., 148.]),
        ([60., 90., 140.], [30., 45., 80.]), ([130., 75., 45.], [70., 40., 25.]), ([95., 145., 50.], [40., 65., 25.]),
        ([215., 185., 135.], [160., 130., 90.]), ([120., 125., 130.], [150., 75., 30.]), ([230., 230., 230.], [40., 40., 40.]),
        ([230., 230., 230.], [180., 50., 40.]), ([40., 110., 140.], [20., 60., 95.]), ([250., 250., 252.], [200., 212., 232.]),
        ([120., 95., 70.], [50., 38., 28.]), ([170., 80., 55.], [85., 40., 30.]),
    ];
    let n = velune_texture::SIZE;
    let cell = 400;
    let mut sheet = vec![0u8; cell * 5 * cell * 4 * 3];
    for (i, name) in velune_texture::NAMES.iter().enumerate() {
        let start = std::time::Instant::now();
        let t = velune_texture::generate(name).unwrap();
        eprintln!("{name}: {:?}", start.elapsed());
        let (a, b) = colours[i];
        for y in 0..cell {
            for x in 0..cell {
                // Two repeats across, box filtered.
                let mut sum = [0.0f32; 3];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let tx = (x * 2 + dx) * n / cell % n;
                    let ty = (y * 2 + dy) * n / cell % n;
                    let p = &t[(ty * n + tx) * 4..][..4];
                    let m = p[0] as f32 / 255.0;
                    let (nx, ny) = (p[1] as f32 / 127.5 - 1.004, p[2] as f32 / 127.5 - 1.004);
                    let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
                    let light = 0.35 + 0.95 * (-nx * 0.5 - ny * 0.6 + nz * 0.62).max(0.0);
                    for k in 0..3 {
                        sum[k] += (a[k] + (b[k] - a[k]) * m) * light * 0.25;
                    }
                }
                let at = ((i / 5 * cell + y) * cell * 5 + i % 5 * cell + x) * 3;
                for k in 0..3 {
                    sheet[at + k] = sum[k].clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    sheet.truncate(cell * 5 * cell * 4 * 3);
    let dir = std::env::var("FORMA_RENDERS").map(std::path::PathBuf::from).unwrap_or_else(|_| env!("CARGO_TARGET_TMPDIR").into());
    std::fs::create_dir_all(&dir).unwrap();
    image::save_buffer(dir.join("textures.png"), &sheet, (cell * 5) as u32, (cell * 4) as u32, image::ExtendedColorType::Rgb8).unwrap();
}

#[test]
fn save_rooms() {
    let Some(mut h) = gpu() else { return };
    let dir = std::env::var("FORMA_RENDERS").map(std::path::PathBuf::from).unwrap_or_else(|_| env!("CARGO_TARGET_TMPDIR").into());
    std::fs::create_dir_all(&dir).unwrap();
    let part = |id: &str, mesh: &str, at: [f32; 3], size: [f32; 3], material: &str| {
        json!({"id": id, "mesh": mesh, "matrix": matrix(at, size.map(|s| s * 0.5)), "materials": [material]})
    };
    let tex = |color: &str, color2: &str, texture: &str, scale: f32, roughness: f32| {
        json!({"color": color, "color2": color2, "texture": texture, "texture_scale": scale, "roughness": roughness})
    };
    let materials = json!({
        "floor": tex("#b07c4c", "#5a3820", "planks", 1.6, 0.4),
        "brick": tex("#a24b38", "#c9bfb0", "brick", 1.6, 0.85),
        "plaster": tex("#d9d2c5", "#c4bcae", "concrete", 2.0, 0.9),
        "wood": tex("#8a5a34", "#4a2c18", "wood", 1.2, 0.35),
        "fabric": tex("#3d5a86", "#22365a", "fabric", 0.5, 0.95),
        "marble": tex("#e8e6e1", "#5a606c", "marble", 1.4, 0.2),
        "leather": tex("#7a3f24", "#452012", "leather", 0.6, 0.5),
        "roof": tex("#aa5038", "#55281e", "roof", 1.2, 0.7),
        "grass": tex("#5f9432", "#2c4a18", "grass", 1.5, 0.9),
        "stone": tex("#968c7d", "#46423c", "stone", 2.0, 0.85),
        "bark": tex("#785f46", "#32261c", "bark", 1.0, 0.9),
        "water": tex("#2a6e8c", "#143c5f", "water", 3.0, 0.08),
        "gold": {"color": "#e8b54a", "metallic": 1.0, "roughness": 0.22},
        "chrome": {"color": "#d8dade", "metallic": 1.0, "roughness": 0.08},
        "steel": {"color": "#c4c6ca", "metallic": 1.0, "roughness": 0.35, "texture": "brushed", "texture_scale": 0.8},
        "car": {"color": "#b5121b", "metallic": 0.3, "roughness": 0.45, "clearcoat": 1.0},
        "glass": {"color": "#a8d8e8", "roughness": 0.04, "opacity": 0.18},
        "lamp": {"color": "#ffffff", "emissive": "#ffd8a0", "emissive_strength": 6.0},
        "window": {"color": "#101010", "emissive": "#ffb860", "emissive_strength": 3.0},
    });
    let at = |from: [f32; 3], to: [f32; 3]| {
        (Mat4::from_translation(from.into()) * Mat4::from_quat(Quat::from_rotation_arc(Vec3::NEG_Z, (Vec3::from(to) - Vec3::from(from)).normalize())))
            .to_cols_array()
            .to_vec()
    };

    let interior = json!({
        "objects": [
            part("floor", "cube", [0.0, 0.0, -0.05], [8.0, 7.0, 0.1], "floor"),
            part("back", "cube", [0.0, 3.6, 1.5], [8.0, 0.2, 3.0], "brick"),
            part("side", "cube", [-4.1, 0.0, 1.5], [0.2, 7.4, 3.0], "plaster"),
            part("top", "cube", [1.3, 1.0, 0.76], [2.0, 1.1, 0.08], "wood"),
            part("l1", "cube", [0.4, 0.55, 0.36], [0.09, 0.09, 0.72], "wood"),
            part("l2", "cube", [2.2, 0.55, 0.36], [0.09, 0.09, 0.72], "wood"),
            part("l3", "cube", [0.4, 1.45, 0.36], [0.09, 0.09, 0.72], "wood"),
            part("l4", "cube", [2.2, 1.45, 0.36], [0.09, 0.09, 0.72], "wood"),
            part("seat", "cube", [-2.3, 2.6, 0.3], [2.4, 1.0, 0.45], "fabric"),
            part("rest", "cube", [-2.3, 3.2, 0.75], [2.4, 0.3, 0.8], "fabric"),
            part("arm", "cube", [-3.6, 2.6, 0.45], [0.3, 1.1, 0.7], "leather"),
            part("block", "cube", [2.9, 2.7, 0.55], [0.9, 0.9, 1.1], "marble"),
            part("orb", "sphere", [2.9, 2.7, 1.45], [0.7, 0.7, 0.7], "gold"),
            part("ball", "sphere", [1.0, 0.9, 1.05], [0.5, 0.5, 0.5], "chrome"),
            part("vase", "sphere", [1.75, 1.1, 1.0], [0.4, 0.4, 0.4], "glass"),
            part("ring", "torus", [0.2, -1.3, 0.09], [1.0, 1.0, 1.0], "steel"),
            part("red", "sphere", [-1.4, 0.2, 0.45], [0.9, 0.9, 0.9], "car"),
            part("bulb", "sphere", [-3.4, 1.4, 1.9], [0.25, 0.25, 0.25], "lamp"),
        ],
        "materials": materials,
        "lights": [
            {"kind": "sun", "color": "#fff0d8", "intensity": 2.2, "softness": 0.35, "matrix": at([3.0, -3.0, 4.0], [0.0, 0.0, 0.0])},
            {"kind": "spot", "color": "#fff4e0", "intensity": 25.0, "angle": 80.0, "matrix": at([1.5, -0.5, 2.9], [1.0, 1.4, 0.0])},
            {"kind": "point", "color": "#ffcf90", "intensity": 5.0, "matrix": matrix([-3.2, 1.4, 1.9], [1.0; 3])},
        ],
        "environment": {"sky": "#b8c8dc", "horizon": "#d8d2c8", "ground": "#6a5c4c", "intensity": 0.55, "ao": 0.8},
        "options": {"grid": false},
    });

    let outdoor = |sky: &str, horizon: &str, ground: &str, intensity: f32, sun_color: &str, power: f32, from: [f32; 3], fog: f32, extra: Vec<Value>| {
        let mut lights = vec![json!({"kind": "sun", "color": sun_color, "intensity": power, "softness": 0.25, "matrix": at(from, [0.0, 0.0, 0.0])})];
        lights.extend(extra);
        json!({
            "objects": [
                part("lawn", "cube", [0.0, 0.0, -0.1], [60.0, 60.0, 0.2], "grass"),
                part("pond", "cube", [4.5, -2.0, 0.0], [4.0, 3.0, 0.04], "water"),
                part("house", "cube", [-1.0, 1.0, 1.25], [3.4, 2.6, 2.5], "brick"),
                part("roof", "cube", [-1.0, 1.0, 2.65], [3.8, 3.0, 0.3], "roof"),
                part("door", "cube", [-1.6, -0.32, 0.8], [0.8, 0.1, 1.6], "wood"),
                part("win", "cube", [0.0, -0.32, 1.35], [0.9, 0.08, 0.8], "window"),
                part("wall", "cube", [-5.0, -1.5, 0.45], [3.0, 0.5, 0.9], "stone"),
                part("trunk", "cube", [3.4, 2.4, 0.9], [0.45, 0.45, 1.8], "bark"),
                part("crown", "sphere", [3.4, 2.4, 2.5], [2.2, 2.2, 1.9], "grass"),
                part("orb", "sphere", [1.6, -2.4, 0.45], [0.9, 0.9, 0.9], "chrome"),
                part("lamp", "sphere", [-3.2, -1.0, 1.7], [0.3, 0.3, 0.3], "lamp"),
                part("post", "cube", [-3.2, -1.0, 0.8], [0.08, 0.08, 1.6], "steel"),
            ],
            "materials": materials,
            "lights": lights,
            "environment": {"sky": sky, "horizon": horizon, "ground": ground, "intensity": intensity, "fog": fog, "bloom": 0.35},
            "options": {"grid": false},
        })
    };
    let point = |p: [f32; 3], color: &str, power: f32| json!({"kind": "point", "color": color, "intensity": power, "matrix": matrix(p, [1.0; 3])});

    let day = outdoor("#4a80d0", "#c4d6ea", "#56604a", 1.0, "#fff2dc", 3.2, [-3.0, -5.0, 4.0], 0.008, vec![]);
    let sunset = outdoor("#34406e", "#f09050", "#3a2a22", 0.8, "#ff9848", 3.5, [-8.0, 5.0, 1.8], 0.015, vec![]);
    let night = outdoor(
        "#05081a", "#141c34", "#06070a", 0.7, "#6080c0", 0.35, [4.0, -3.0, 6.0], 0.0,
        vec![point([-3.2, -1.0, 1.75], "#ffc880", 14.0), point([0.0, -0.9, 1.4], "#ffb060", 6.0)],
    );
    let views = [
        ("interior.png", interior.clone(), Camera { eye: [3.6, -4.6, 2.7], target: [-0.4, 1.3, 0.7], fov: 48.0, ..Default::default() }),
        ("floor_grazing.png", interior, Camera { eye: [3.0, -3.3, 0.55], target: [0.0, 1.5, 0.45], fov: 55.0, aperture: 0.6, focus: Some(4.2), ..Default::default() }),
        ("day.png", day, Camera { eye: [4.5, -10.0, 4.0], target: [0.0, 0.0, 1.2], ..Default::default() }),
        ("sunset.png", sunset, Camera { eye: [3.0, -11.0, 1.9], target: [-0.3, 0.0, 1.5], ..Default::default() }),
        ("night.png", night, Camera { eye: [1.0, -10.5, 3.0], target: [-0.6, 0.0, 1.2], ..Default::default() }),
    ];
    for (name, s, c) in views {
        let pixels = h.render(&scene(s), &c, 1200, 800).unwrap();
        image::save_buffer(dir.join(name), &pixels, 1200, 800, image::ExtendedColorType::Rgba8).unwrap();
    }
}

#[test]
fn save_low_quality() {
    let Some(mut h) = gpu() else { return };
    let dir = std::env::var("FORMA_RENDERS").map(std::path::PathBuf::from).unwrap_or_else(|_| env!("CARGO_TARGET_TMPDIR").into());
    std::fs::create_dir_all(&dir).unwrap();
    let c = Camera { eye: [3.5, -10.0, 5.5], target: [0.2, 0.0, 0.5], ..Default::default() };
    for quality in ["low", "medium", "high"] {
        let mut s = showcase();
        s.options.quality = serde_json::from_value(quality.into()).unwrap();
        let pixels = h.render(&s, &c, 600, 400).unwrap();
        image::save_buffer(dir.join(format!("quality_{quality}.png")), &pixels, 600, 400, image::ExtendedColorType::Rgba8).unwrap();
    }
}

/// Bones go through other shaders than plain objects, so the same place has to give the same picture.
#[test]
fn bones_draw_like_a_matrix() {
    let Some(mut h) = gpu() else { return };
    let place = Mat4::from_translation(Vec3::new(0.3, 0.2, 1.4)) * Mat4::from_rotation_z(0.8) * Mat4::from_rotation_x(0.5);
    let mut boned = cube();
    boned.skin = vec![[[0, 1, 0, 0], [155, 100, 0, 0]]; boned.vertices.len()];
    h.set_mesh("plain", &cube());
    h.set_mesh("boned", &MeshData::from_bytes(&boned.to_bytes()).unwrap());
    let floor = json!({"id": "floor", "mesh": "plain", "matrix": matrix([0.0, 0.0, -1.1], [6.0, 6.0, 0.1]), "materials": [null]});
    let picture = |h: &mut Headless, mesh: &str, quality: &str, glass: bool| {
        let m = place.to_cols_array().to_vec();
        let mut o = json!({"id": "a", "mesh": mesh, "matrix": m, "materials": ["m"]});
        if mesh == "boned" {
            // Where the mesh stood when it was bound does not matter any more.
            (o["matrix"], o["bones"]) = (json!(Mat4::IDENTITY.to_cols_array().to_vec()), json!([m, m]));
        }
        let s = scene(json!({"objects": [floor, o], "options": {"grid": false, "quality": quality},
            "materials": {"m": {"color": "#c07040", "texture": "brick", "opacity": if glass { 0.6 } else { 1.0 }}}}));
        h.render(&s, &camera([4.0, -6.0, 4.0]), SIZE, SIZE).unwrap()
    };
    for (quality, glass) in [("low", false), ("medium", false), ("high", false), ("high", true)] {
        let (a, b) = (picture(&mut h, "plain", quality, glass), picture(&mut h, "boned", quality, glass));
        let worst = a.iter().zip(&b).filter(|(a, b)| a.abs_diff(**b) > 6).count();
        assert!(worst < 60, "{quality} glass={glass}: {worst} bytes differ");
    }
    let hit = h.pick(&camera([4.0, -6.0, 4.0]), SIZE, SIZE, 100.0, 60.0, 5.0).expect("the bent cube can be picked");
    assert_eq!(hit.object, "a");
    let b = h.renderer.bounds(Some("a")).unwrap();
    assert!((b.0 + b.1).distance(Vec3::new(0.6, 0.4, 2.8)) < 1e-3, "{b:?}");
}

#[test]
fn clips_play_between_their_samples() {
    let Some(mut h) = gpu() else { return };
    h.set_mesh("c", &cube());
    let still = matrix([0.0; 3], [1.0; 3]);
    let shape = json!([{"key": "c", "materials": ["m"], "two_sided": false}]);
    let head = json!({"fps": 10.0, "frames": 3, "lights": [sun([0.0, -1.0, 1.0], "#ffffff", 3.0)], "suns": null,
        "objects": [
            {"id": "a", "matrix": still, "bones": [], "path": 0, "bone_paths": [], "shown": null, "visible": true, "shapes": shape, "picks": null},
            {"id": "b", "matrix": still, "bones": [], "path": null, "bone_paths": [], "shown": [0, 1, 0], "visible": false, "shapes": shape, "picks": null}],
        "moved_lights": [], "cameras": [{"id": "cam", "matrix": matrix([0.0, 0.0, 9.0], [1.0; 3]), "camera": {"fov": 30.0, "aperture": 0.0, "focus": null}, "path": null, "props": null}],
        "materials": {"m": {"color": "#ff0000"}}, "material_series": {"m": [{"color": "#ff0000"}, {"color": "#00ff00"}, {"color": "#0000ff"}]},
        "environment": {}, "environment_series": null});
    let mut text = head.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    let turn = |deg: f32, x: f32| Mat4::from_translation(Vec3::X * x) * Mat4::from_rotation_z(deg.to_radians());
    let path = [turn(0.0, 0.0), turn(60.0, 1.0), turn(120.0, 2.0)].into_iter().flat_map(|m| m.to_cols_array()).flat_map(f32::to_le_bytes);
    let bytes = [(text.len() as u32).to_le_bytes().to_vec(), text, path.collect()].concat();
    assert!(velune_render::Clip::from_bytes(&bytes[..bytes.len() - 64]).is_err());
    h.renderer.set_clip(velune_render::Clip::from_bytes(&bytes).unwrap());

    assert!(h.renderer.seek(0.05, None).is_none());
    let (lo, hi) = h.renderer.bounds(Some("a")).unwrap();
    assert!(((lo.x + hi.x) * 0.5 - 0.5).abs() < 1e-4);
    let reach = 2.0 * (30f32.to_radians().cos() + 30f32.to_radians().sin());
    assert!((hi.y - lo.y - reach).abs() < 1e-3, "turned by 30 degrees without shrinking");
    assert!(h.renderer.bounds(Some("b")).is_none(), "hidden");
    let camera = h.renderer.seek(0.1, Some("cam")).expect("the camera exists");
    assert!((camera.focus.unwrap() - 9.0).abs() < 1e-3 && h.renderer.bounds(Some("b")).is_some());
    let px = h.pixels(&camera, 64, 64).unwrap();
    let middle = &px[(32 * 64 + 40) * 4..][..3];
    assert!(middle[1] > middle[0].max(middle[2]) + 40, "green at 0.1 s: {middle:?}");
    // Past the end it stays at the end.
    h.renderer.seek(9.0, None);
    let (lo, hi) = h.renderer.bounds(Some("a")).unwrap();
    assert!(((lo.x + hi.x) * 0.5 - 2.0).abs() < 1e-4);
}

#[test]
fn water_shows_what_is_behind_it() {
    let Some(mut h) = gpu() else { return };
    let camera = Camera { eye: [0.0, -10.0, 0.0], ..Default::default() };
    for quality in ["low", "medium", "high"] {
        // Red on the left, green on the right, and a block of water in front of both.
        let mut picture = |thick: f32| {
            let slab = |id: &str, at: [f32; 3], size: [f32; 3], m: &str| json!({"id": id, "mesh": "cube", "matrix": matrix(at, size), "materials": [m]});
            let mut objects = vec![slab("l", [-2.0, 2.0, 0.0], [2.0, 0.1, 2.0], "red"), slab("r", [2.0, 2.0, 0.0], [2.0, 0.1, 2.0], "green")];
            if thick > 0.0 {
                // Its back stays against the slabs: depth is measured up to what is behind.
                objects.push(slab("w", [0.0, 1.9 - thick, 0.0], [1.0, thick, 1.0], "water"));
            }
            let s = scene(json!({"objects": objects, "options": {"grid": false, "quality": quality}, "materials": {
                "red": {"color": "#e05040"}, "green": {"color": "#50d060"}, "water": {"color": "#c0e8f0", "roughness": 0.05, "transmission": 1.0}}}));
            h.render(&s, &camera, SIZE, SIZE).unwrap()
        };
        let at = |p: &[u8], x: u32, y: u32| [0, 1, 2].map(|i| p[((y * SIZE + x) * 4) as usize + i] as i32);
        let (dry, thin, thick) = (picture(0.0), picture(0.1), picture(0.8));
        let (left, right) = (at(&thick, 85, 100), at(&thick, 115, 100));
        assert!(left[0] > right[0] && right[1] > left[1], "{quality}: both colours show through: {left:?} {right:?}");
        assert!(left.iter().sum::<i32>() > 40 && right.iter().sum::<i32>() > 40, "{quality}: not black: {left:?} {right:?}");
        assert!(at(&thick, 85, 100)[0] < at(&dry, 85, 100)[0], "{quality}: water takes red away");
        // Low draws liquids as glass, which has no depth to absorb with.
        if quality != "low" {
            assert!(at(&thick, 85, 100)[0] + 8 < at(&thin, 85, 100)[0], "{quality}: more water, less red: {:?} {:?} {:?}", at(&dry, 85, 100), at(&thin, 85, 100), at(&thick, 85, 100));
        }
    }
}

#[test]
fn effects_light_hide_and_follow_the_time() {
    let Some(mut h) = gpu() else { return };
    h.set_mesh("c", &cube());
    let camera = Camera { eye: [0.0, -9.0, 1.5], target: [0.0, 0.0, 1.5], ..Default::default() };
    let sum = |p: &[u8]| p.as_chunks::<4>().0.iter().map(|p| p[0] as u64 + p[1] as u64 + p[2] as u64).sum::<u64>();
    for quality in ["low", "medium", "high"] {
        let mut picture = |effect: Value, time: Value| {
            let floor = json!({"id": "floor", "mesh": "c", "matrix": matrix([0.0, 0.0, -0.1], [4.0, 4.0, 0.1])});
            let effects = if effect.is_null() { json!([]) } else { json!([effect]) };
            let s = scene(json!({"objects": [floor], "effects": effects, "time": time, "options": {"grid": false, "quality": quality}, "environment": {"intensity": 0.6, "background": "#808080"}}));
            h.render(&s, &camera, SIZE, SIZE).unwrap()
        };
        let empty = picture(Value::Null, Value::Null);
        let fire = json!({"effect": "fire", "size": [1.0, 1.0, 2.0], "start": 1.0});
        let burning = picture(fire.clone(), json!(3.0));
        assert!(sum(&burning) > sum(&empty) + 100_000, "{quality}: {} {}", sum(&burning), sum(&empty));
        assert_eq!(burning, picture(fire.clone(), json!(3.0)), "{quality}: the same moment, the same picture");
        assert_ne!(burning, picture(fire.clone(), json!(3.1)));
        assert_eq!(empty, picture(fire, json!(0.5)), "{quality}: not yet");
        // Smoke hides what is behind it.
        let smoke = picture(json!({"effect": "smoke", "size": [1.5, 1.5, 3.0], "color": "#000000"}), Value::Null);
        assert!(sum(&smoke) + 100_000 < sum(&empty), "{quality}: {} {}", sum(&smoke), sum(&empty));
    }
}

#[test]
fn a_lamp_right_in_front_of_a_surface_leaves_no_hole() {
    let Some(mut h) = gpu() else { return };
    h.set_mesh("c", &cube());
    // Behind each of these lamps is the middle of a pixel, where light and view fall together. Rounding decides which ones go wrong.
    let camera = Camera { eye: [1.3, -9.0, 0.7], target: [0.0, 0.0, 0.1], ..Default::default() };
    for i in 0..16 {
        let lamps: Vec<Value> = (0..15).map(|k| {
            let (x, y) = ((i * 37 + k * 61) % 160 + 20, (i * 53 + k * 29) % 160 + 20);
            let (from, dir) = camera.ray(SIZE, SIZE, x as f32 + 0.5, y as f32 + 0.5, None);
            json!({"kind": "point", "matrix": matrix((from + dir * (5.0 + k as f32 * 0.17)).to_array(), [1.0; 3]), "intensity": 0.4})
        }).collect();
        let s = scene(json!({"objects": [{"id": "wall", "mesh": "c", "matrix": matrix([0.0, 1.0, 0.0], [6.0, 1.0, 6.0])}], "options": {"grid": false},
            "lights": lamps, "environment": {"bloom": 0.5}}));
        let p = h.render(&s, &camera, SIZE, SIZE).unwrap();
        let dark = p.as_chunks::<4>().0.iter().map(|p| p[1]).min().unwrap();
        assert!(dark > 60, "picture {i}: {dark}");
    }
}
