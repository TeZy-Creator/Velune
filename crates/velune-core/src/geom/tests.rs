use super::{apart_from_itself, boolean, generate, organic, run, to_manifold};
use crate::mesh::Mesh;
use crate::op::{BoolMode, Op};
use glam::DVec3;
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::sync::Arc;

fn try1(op: Value, inputs: &[&Mesh]) -> anyhow::Result<Mesh> {
    let op: Op = serde_json::from_value(op)?;
    let inputs: Vec<Arc<Mesh>> = inputs.iter().map(|m| Arc::new((*m).clone())).collect();
    run(&op, "n", &inputs)
}

fn run1(op: Value, inputs: &[&Mesh]) -> Mesh {
    match try1(op.clone(), inputs) {
        Ok(m) => m,
        Err(e) => panic!("{op}: {e}"),
    }
}

fn near(a: f64, b: f64, rel: f64) {
    assert!((a - b).abs() <= rel * b.abs().max(1.0), "{a} != {b}");
}

/// Closed, with exactly this volume.
fn solid(m: &Mesh, volume: f64, rel: f64) {
    assert!(m.is_closed(), "not closed: {} faces", m.faces.len());
    near(m.volume(), volume, rel);
}

fn tagged(m: &Mesh, tag: &str) -> usize {
    m.faces.iter().filter(|f| f.attr.tags.contains(tag)).count()
}

fn size(m: &Mesh) -> DVec3 {
    let (a, b) = m.bounds().unwrap();
    b - a
}

fn cube(s: f64) -> Mesh {
    run1(json!({"op":"box","size":[s,s,s]}), &[])
}

fn at(m: &Mesh, t: [f64; 3]) -> Mesh {
    run1(json!({"op":"transform","translate":t}), &[m])
}

fn l_shape() -> Mesh {
    run1(json!({"op":"extrude_profile","points":[[0,0],[2,0],[2,1],[1,1],[1,2],[0,2]],"height":1}), &[])
}

#[test]
fn generators() {
    let b = run1(json!({"op":"box","size":[1,2,3],"segments":[2,3,4]}), &[]);
    solid(&b, 6.0, 1e-12);
    assert_eq!((b.faces.len(), tagged(&b, "n.top"), tagged(&b, "n.front")), (52, 6, 8));
    assert_eq!(size(&b), DVec3::new(1.0, 2.0, 3.0));
    let s = run1(json!({"op":"sphere","radius":2,"segments":96,"rings":48}), &[]);
    solid(&s, 4.0 / 3.0 * PI * 8.0, 0.005);
    let c = run1(json!({"op":"cylinder","radius":1,"height":2,"segments":128}), &[]);
    solid(&c, 2.0 * PI, 0.001);
    assert_eq!((tagged(&c, "n.top"), tagged(&c, "n.side")), (1, 128));
    let cone = run1(json!({"op":"cylinder","radius":1,"height":3,"top_radius":0,"segments":128}), &[]);
    solid(&cone, PI, 0.001);
    let t = run1(json!({"op":"torus","radius":3,"tube":1,"segments":96,"tube_segments":48}), &[]);
    solid(&t, 2.0 * PI * PI * 3.0, 0.005);
    let p = run1(json!({"op":"plane","size":[2,3],"segments":[4,5]}), &[]);
    assert_eq!(p.faces.len(), 20);
    near(p.area(), 6.0, 1e-12);
    near(p.normal(&p.faces[0]).z, 1.0, 1e-12);
}

#[test]
fn profiles_and_revolve() {
    let l = l_shape();
    solid(&l, 3.0, 1e-12);
    assert_eq!((l.faces.len(), tagged(&l, "n.top"), tagged(&l, "n.side")), (8, 1, 6));
    // Hole, with collinear points on both outlines.
    let h = run1(
        json!({"op":"extrude_profile","points":[[0,0],[2,0],[4,0],[4,4],[0,4]],
               "holes":[[[1,1],[1,2],[1,3],[3,3],[3,1]]],"height":2,"segments":2}),
        &[],
    );
    solid(&h, 24.0, 1e-12);
    assert_eq!(tagged(&h, "n.hole"), 10);
    let tw = run1(
        json!({"op":"extrude_profile","points":[[-1,-1],[1,-1],[1,1],[-1,1]],"height":2,"twist":90,"segments":16,"taper":0.5}),
        &[],
    );
    assert!(tw.is_closed() && tw.volume() > 3.0 && tw.volume() < 8.0);
    // Square ring of section 1x1 at radius 2.5.
    let ring = run1(
        json!({"op":"revolve","points":[[2,0],[2,1],[3,1],[3,0]],"closed":true,"segments":128}),
        &[],
    );
    solid(&ring, 5.0 * PI, 0.001);
    let circle: Vec<[f64; 2]> =
        (0..48).map(|i| (i as f64 / 48.0 * 2.0 * PI).sin_cos()).map(|(s, c)| [3.0 + c, s]).collect();
    let torus = run1(json!({"op":"revolve","points":circle,"closed":true,"segments":96}), &[]);
    solid(&torus, 2.0 * PI * PI * 3.0, 0.01);
    let half = run1(json!({"op":"revolve","points":[[0,0],[1,0],[1,2],[0,2]],"angle":180,"segments":64}), &[]);
    solid(&half, PI, 0.002);
    let vase = run1(json!({"op":"revolve","points":[[0,0],[1,0],[1,2]]}), &[]);
    assert!(!vase.is_closed() && vase.faces.len() == 64);
}

#[test]
fn sweep_and_loft() {
    let square = json!([[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]]);
    let s = run1(json!({"op":"sweep","path":[[0,0,0],[0,0,5]],"profile":square}), &[]);
    solid(&s, 5.0, 1e-12);
    assert_eq!((tagged(&s, "n.start"), tagged(&s, "n.end"), tagged(&s, "n.side")), (1, 1, 4));
    // A mitred corner keeps the section, so volume = area x path length.
    let bent = run1(json!({"op":"sweep","path":[[0,0,0],[4,0,0],[4,4,0]],"profile":square}), &[]);
    solid(&bent, 8.0, 1e-9);
    let loop_path = run1(
        json!({"op":"sweep","path":[[0,0,0],[4,0,1],[4,4,0],[0,4,1]],"radius":0.3,"smooth":8,"closed":true}),
        &[],
    );
    assert!(loop_path.is_closed() && loop_path.volume() > 2.0);
    let sq = |z: f64, r: f64| json!([[-r, -r, z], [r, -r, z], [r, r, z], [-r, r, z]]);
    for sections in [[sq(0.0, 1.0), sq(3.0, 1.0)], [sq(3.0, 1.0), sq(0.0, 1.0)]] {
        solid(&run1(json!({"op":"loft","sections":sections}), &[]), 12.0, 1e-12);
    }
    let smooth = run1(json!({"op":"loft","sections":[sq(0.0,1.0), sq(1.0,2.0), sq(2.0,1.0)],"smooth":4}), &[]);
    assert!(smooth.is_closed() && smooth.faces.len() == 34);
}

#[test]
fn mesh_and_hull() {
    let tet = run1(
        json!({"op":"mesh","positions":[[0,0,0],[1,0,0],[0,1,0],[0,0,1]],
               "faces":[[0,2,1],[0,1,3],[1,2,3],[2,0,3]],"tags":{"base":[0]},"materials":{"red":[1]}}),
        &[],
    );
    solid(&tet, 1.0 / 6.0, 1e-12);
    assert_eq!(tagged(&tet, "n.base"), 1);
    assert_eq!(tet.faces[1].attr.material.as_deref(), Some("red"));
    let mut pts = vec![];
    for i in 0..27 {
        pts.push([(i % 3) as f64, (i / 3 % 3) as f64, (i / 9) as f64]);
    }
    let h = run1(json!({"op":"hull","points":pts}), &[]);
    solid(&h, 8.0, 1e-9);
    assert_eq!(h.faces.len(), 6);
    let mut painted = cube(1.0);
    super::default_material(&mut painted, &Some("steel".into()));
    assert!(painted.faces.iter().all(|f| f.attr.material.as_deref() == Some("steel")));
}

#[test]
fn transform_extrude_inset() {
    let c = cube(2.0);
    let moved = run1(json!({"op":"transform","translate":[5,0,0],"rotate":[0,0,90],"scale":[1,2,-1]}), &[&c]);
    solid(&moved, 16.0, 1e-9);
    near(size(&moved).x, 4.0, 1e-9);
    let lifted = run1(json!({"op":"transform","select":{"side":"top"},"translate":[0,0,1]}), &[&c]);
    solid(&lifted, 12.0, 1e-12);

    let e = run1(json!({"op":"extrude","select":{"side":"top"},"distance":1}), &[&c]);
    solid(&e, 12.0, 1e-12);
    assert_eq!((tagged(&e, "n.cap"), tagged(&e, "n.side"), tagged(&e, "n.top")), (1, 4, 1));
    let dent = run1(json!({"op":"extrude","select":{"side":"top"},"distance":-1}), &[&c]);
    solid(&dent, 4.0, 1e-12);
    let all = run1(json!({"op":"extrude","select":{},"distance":1,"individual":true}), &[&c]);
    solid(&all, 8.0 + 6.0 * 4.0, 1e-12);
    let shell = run1(json!({"op":"extrude","select":{},"distance":3f64.sqrt()}), &[&c]);
    solid(&shell, 64.0, 1e-9);
    let grid = run1(json!({"op":"box","size":[2,2,2],"segments":[2,2,2]}), &[]);
    let region = run1(json!({"op":"extrude","select":{"side":"top"},"distance":1,"taper":0.5}), &[&grid]);
    assert!(region.is_closed() && tagged(&region, "n.side") == 8);
    near(region.volume(), 8.0 + 4.0 / 3.0 * 1.75, 1e-9);

    let i = run1(json!({"op":"inset","select":{"side":"top"},"width":0.5}), &[&c]);
    solid(&i, 8.0, 1e-12);
    assert_eq!((tagged(&i, "n.inner"), tagged(&i, "n.border")), (1, 4));
    let boss = run1(json!({"op":"extrude","select":{"tag":"n.inner"},"distance":2}), &[&i]);
    solid(&boss, 10.0, 1e-12);
    let sunk = run1(json!({"op":"inset","select":{"side":"top"},"width":0.5,"depth":1}), &[&c]);
    solid(&sunk, 8.0 - (4.0 + 1.0 + 2.0) / 3.0, 1e-9);
}

#[test]
fn subdivide() {
    let c = cube(2.0);
    let s = run1(json!({"op":"subdivide","levels":3}), &[&c]);
    assert!(s.is_closed() && s.faces.len() == 384 && tagged(&s, "n.top") == 64 && s.volume() < 6.0);
    let linear = run1(json!({"op":"subdivide","levels":2,"smooth":false}), &[&c]);
    solid(&linear, 8.0, 1e-12);
    let creased = run1(json!({"op":"subdivide","levels":3,"crease":{"sharper_than":30}}), &[&c]);
    solid(&creased, 8.0, 1e-12);
    let p = run1(json!({"op":"plane","size":[2,2]}), &[]);
    let ps = run1(json!({"op":"subdivide","levels":2}), &[&p]);
    assert!(ps.faces.len() == 16 && ps.area() > 2.5 && ps.area() < 4.0);
}

#[test]
fn cut() {
    let c = cube(2.0);
    let cutting = |m: &Mesh, o: [f64; 3], n: [f64; 3], keep: &str| {
        run1(json!({"op":"cut","origin":o,"normal":n,"keep":keep}), &[m])
    };
    let both = cutting(&c, [0.0; 3], [0.0, 0.0, 1.0], "both");
    solid(&both, 8.0, 1e-12);
    assert_eq!(both.faces.len(), 10);
    for m in [c.clone(), l_shape(), run1(json!({"op":"torus","radius":3,"tube":1}), &[])] {
        for n in [[0.0, 0.0, 1.0], [1.0, 0.3, 0.2], [1.0, -1.0, 0.0]] {
            let (a, b) = m.bounds().unwrap();
            let o = ((a + b) / 2.0 + 0.11).to_array();
            let up = cutting(&m, o, n, "above");
            let down = cutting(&m, o, n, "below");
            assert!(up.is_closed() && down.is_closed(), "{n:?} on {} faces", m.faces.len());
            assert!(tagged(&up, "n.cut") > 0);
            near(up.volume() + down.volume(), m.volume(), 1e-9);
        }
    }
    // Horizontal slice through a torus: the cap is a ring with a hole.
    let t = run1(json!({"op":"torus","radius":3,"tube":1}), &[]);
    let half = cutting(&t, [0.0; 3], [0.0, 0.0, 1.0], "below");
    solid(&half, t.volume() / 2.0, 1e-9);
    // A concave face crossed by the plane four times.
    let u = run1(
        json!({"op":"extrude_profile","points":[[0,0],[3,0],[3,3],[2,3],[2,1],[1,1],[1,3],[0,3]],"height":1}),
        &[],
    );
    let top = cutting(&u, [0.0, 2.0, 0.0], [0.0, 1.0, 0.0], "above");
    solid(&top, 2.0, 1e-12);
    // Cutting exactly along a face keeps the whole box.
    solid(&cutting(&c, [0.0, 0.0, 1.0], [0.0, 0.0, 1.0], "below"), 8.0, 1e-12);
    assert!(try1(json!({"op":"cut","origin":[0,0,1],"keep":"above"}), &[&c]).is_err());
}

#[test]
fn delete_bridge_solidify_mirror() {
    let c = cube(2.0);
    let open = run1(json!({"op":"delete","select":{"side":"top"}}), &[&c]);
    assert!(!open.is_closed() && open.faces.len() == 5);
    let two = run1(json!({"op":"join"}), &[&c, &at(&c, [0.0, 0.0, 5.0])]);
    let top_of_low = json!({"normal":[0,0,1],"within":[[-1,-1,0.9],[1,1,1.1]]});
    let bottom_of_high = json!({"normal":[0,0,-1],"within":[[-1,-1,3.9],[1,1,4.1]]});
    let b = run1(json!({"op":"bridge","from":top_of_low,"to":bottom_of_high}), &[&two]);
    solid(&b, 8.0 + 8.0 + 12.0, 1e-12);
    assert_eq!(tagged(&b, "n.bridge"), 4);

    let shell = run1(json!({"op":"solidify","thickness":0.25}), &[&open]);
    solid(&shell, 8.0 - 1.5 * 1.5 * 1.75, 1e-9);
    assert_eq!((tagged(&shell, "n.outer"), tagged(&shell, "n.inner"), tagged(&shell, "n.rim")), (5, 5, 4));

    let half = at(&run1(json!({"op":"box","size":[1,2,2]}), &[]), [0.5, 0.0, 0.0]);
    let full = run1(json!({"op":"mirror","axis":"x"}), &[&half]);
    solid(&full, 8.0, 1e-12);
    assert_eq!(full.faces.len(), 10);
    let apart = run1(json!({"op":"mirror","axis":"x","offset":-1,"merge":false}), &[&half]);
    solid(&apart, 8.0, 1e-12);
    near(size(&apart).x, 4.0, 1e-12);
}

#[test]
fn repair_triangulate_tag_paint() {
    // Exploded cube with flipped faces and one missing.
    let c = cube(2.0);
    let mut broken = Mesh::default();
    for (i, f) in c.faces.iter().enumerate().skip(1) {
        let mut ids: Vec<u32> = f.v.iter().map(|&v| broken.vert(c.pos[v as usize])).collect();
        if i % 2 == 0 {
            ids.reverse();
        }
        broken.face(ids, &f.attr);
    }
    let fixed = run1(json!({"op":"repair"}), &[&broken]);
    solid(&fixed, 8.0, 1e-12);
    let mut inside_out = c.clone();
    inside_out.flip();
    solid(&run1(json!({"op":"repair"}), &[&inside_out]), 8.0, 1e-12);

    let tri = run1(json!({"op":"triangulate"}), &[&l_shape()]);
    solid(&tri, 3.0, 1e-12);
    assert!(tri.faces.iter().all(|f| f.v.len() == 3));
    let t = run1(json!({"op":"tag","select":{"side":"top"},"name":"lid"}), &[&c]);
    assert_eq!(tagged(&t, "n.lid"), 1);
    let p = run1(json!({"op":"paint","select":{"tag":"n.lid"},"material":"oak"}), &[&t]);
    assert_eq!(p.faces.iter().filter(|f| f.attr.material.as_deref() == Some("oak")).count(), 1);
}

fn beveled(m: &Mesh, select: Value, width: f64, segments: u32) -> Mesh {
    let out = run1(json!({"op":"bevel","select":select,"width":width,"segments":segments}), &[m]);
    assert!(out.is_closed(), "bevel open: {select} {width} {segments}");
    assert!(tagged(&out, "n.bevel") > 0);
    out
}

#[test]
fn bevel_cube() {
    let c = cube(2.0);
    let (w, a) = (0.25f64, 2.0 - 0.5);
    // Core + 6 slabs + 12 edge prisms + 8 corners.
    let chamfer = beveled(&c, json!({}), w, 1);
    assert_eq!(chamfer.faces.len(), 6 + 12 + 8);
    solid(&chamfer, a * a * a + 6.0 * a * a * w + 12.0 * a * w * w / 2.0 + 8.0 * w * w * w / 6.0, 1e-9);
    let rounded = a * a * a + 6.0 * a * a * w + 3.0 * PI * w * w * a + 4.0 / 3.0 * PI * w * w * w;
    for seg in [4, 8] {
        let m = beveled(&c, json!({}), w, seg);
        assert_eq!(size(&m), DVec3::splat(2.0));
        assert!(m.volume() < 8.0);
        near(m.volume(), rounded, 0.01);
        // Every point is exactly `w` from the inner box: cylinders and sphere octants.
        for p in &m.pos {
            let d = p.distance(p.clamp(DVec3::splat(-0.75), DVec3::splat(0.75)));
            near(d, w, 1e-6);
        }
    }
    // Too wide is clamped instead of turning inside out.
    let wide = beveled(&c, json!({}), 50.0, 3);
    assert!(wide.volume() > 2.0 && wide.volume() < 8.0);
}

#[test]
fn bevel_partial_and_curved() {
    let c = cube(2.0);
    for seg in [1, 2, 5] {
        let one = beveled(&c, json!({"within":[[0.9,-0.1,0.9],[1.1,0.1,1.1]]}), 0.3, seg);
        assert!(one.volume() < 8.0 && one.volume() > 8.0 - 2.0 * 0.09 / 2.0 - 1e-9);
        assert_eq!(size(&one), DVec3::splat(2.0));
        let two = beveled(&c, json!({"edges":[[4,5],[5,7]]}), 0.3, seg);
        assert!(two.volume() < 8.0 && two.volume() > 7.5);
        let top = beveled(&c, json!({"side":"top"}), 0.3, seg);
        assert!(top.volume() < 8.0 && top.volume() > 7.2);
        let cyl = run1(json!({"op":"cylinder","radius":1,"height":2}), &[]);
        let rim = beveled(&cyl, json!({"tag":"n.top","rim":true}), 0.2, seg);
        assert!(rim.volume() < cyl.volume() && rim.volume() > cyl.volume() - 0.2);
        let l = l_shape();
        let lb = beveled(&l, json!({}), 0.1, seg);
        assert!(lb.volume() < 3.0 && lb.volume() > 2.8, "{}", lb.volume());
    }
    let hole = run1(json!({"op":"cylinder","radius":0.5,"height":4}), &[]);
    let drilled = run1(json!({"op":"boolean","mode":"difference"}), &[&c, &hole]);
    let soft = beveled(&drilled, json!({"sharper_than":60}), 0.1, 3);
    assert!(soft.volume() < drilled.volume() && soft.volume() > drilled.volume() - 0.2);
    let sheet = run1(json!({"op":"plane","size":[2,2],"segments":[2,2]}), &[]);
    let creased = run1(json!({"op":"bevel","width":0.1,"segments":2}), &[&sheet]);
    near(creased.area(), 4.0, 0.1);
}

#[test]
fn blob_and_terrain() {
    let ball = run1(
        json!({"op":"blob","shapes":[{"shape":"ellipsoid","center":[0,0,0],"radii":[1,1,1]}],"resolution":40}),
        &[],
    );
    solid(&ball, 4.0 / 3.0 * PI, 0.02);
    assert!(ball.faces.iter().all(|f| f.v.len() == 4));
    let creature = run1(
        json!({"op":"blob","blend":0.3,"shapes":[
            {"shape":"ellipsoid","center":[0,0,0],"radii":[1,0.7,0.6]},
            {"shape":"capsule","a":[0.6,0,0],"b":[1.6,0,0.8],"ra":0.3,"rb":0.15},
            {"shape":"box","center":[-1,0,0],"size":[0.6,0.6,0.6],"round":0.1,"rotate":[0,0,45]},
            {"shape":"ellipsoid","center":[0,0,0.6],"radii":[0.4,0.4,0.4],"subtract":true}]}),
        &[],
    );
    assert!(creature.is_closed() && creature.volume() > 1.5);
    let t = run1(json!({"op":"terrain","size":[10,10],"height":2,"feature":4,"segments":32,"seed":3}), &[]);
    assert!(!t.is_closed() && t.faces.len() == 1024 && size(&t).z > 0.2 && size(&t).z <= 2.0);
    let block = run1(
        json!({"op":"terrain","size":[10,10],"height":2,"feature":4,"segments":32,"ridged":true,"base":1}),
        &[],
    );
    assert!(block.is_closed() && block.volume() > 100.0 && block.volume() < 300.0);
    assert_eq!((tagged(&block, "n.top"), tagged(&block, "n.side"), tagged(&block, "n.bottom")), (1024, 128, 1));
}

#[test]
fn smooth_displace_deform_sculpt() {
    let ball = run1(json!({"op":"sphere","radius":1}), &[]);
    let soft = run1(json!({"op":"smooth","iterations":3}), &[&ball]);
    assert!(soft.is_closed() && soft.volume() < ball.volume());
    let rough = run1(json!({"op":"displace","strength":0.2,"feature":0.5}), &[&ball]);
    assert!(rough.is_closed() && rough.pos != ball.pos);
    near(rough.volume(), ball.volume(), 0.2);

    let bar = run1(json!({"op":"box","size":[4,1,1],"segments":[64,1,1]}), &[]);
    let bent = run1(json!({"op":"deform","kind":"bend","axis":"x","amount":180}), &[&bar]);
    solid(&bent, 4.0, 0.005);
    near(size(&bent).z, 8.0 / PI + 1.0, 0.01);
    let twisted = run1(json!({"op":"deform","kind":"twist","axis":"x","amount":90}), &[&bar]);
    solid(&twisted, 4.0, 0.01);
    let tapered = run1(json!({"op":"deform","kind":"taper","axis":"x","amount":0.5}), &[&bar]);
    solid(&tapered, 4.0 * 1.75 / 3.0, 1e-3);

    let up = run1(
        json!({"op":"sculpt","strokes":[{"brush":"grab","center":[0,0,1],"radius":0.5,"offset":[0,0,1]}]}),
        &[&ball],
    );
    near(up.bounds().unwrap().1.z, 2.0, 1e-9);
    for brush in ["inflate", "smooth", "flatten", "pinch"] {
        let m = run1(json!({"op":"sculpt","strokes":[{"brush":brush,"center":[1,0,0],"radius":0.8}]}), &[&ball]);
        assert!(m.is_closed() && m.pos != ball.pos, "{brush}");
    }
}

#[test]
fn booleans() {
    let c = cube(2.0);
    let cyl = run1(json!({"op":"cylinder","radius":0.5,"height":4,"segments":64}), &[]);
    let hole = 64.0 / 2.0 * 0.25 * (2.0 * PI / 64.0).sin() * 2.0;
    let d = run1(json!({"op":"boolean","mode":"difference"}), &[&c, &cyl]);
    solid(&d, 8.0 - hole, 1e-9);
    assert!(tagged(&d, "n.cut") == 64 && tagged(&d, "n.side") > 0);
    // Faces with a hole stay triangles; untouched ones come back as quads.
    assert!(d.faces.iter().filter(|f| f.v.len() == 4).count() >= 68);
    let i = run1(json!({"op":"boolean","mode":"intersection"}), &[&c, &cyl]);
    solid(&i, hole, 1e-9);
    let shifted = at(&c, [1.0, 1.0, 0.0]);
    let u = run1(json!({"op":"boolean","mode":"union"}), &[&c, &shifted]);
    solid(&u, 14.0, 1e-9);
    assert!(u.faces.len() < 20, "{}", u.faces.len());
    // Coplanar union and a result that is bevelled and cut again.
    let side = at(&c, [2.0, 0.0, 0.0]);
    solid(&run1(json!({"op":"boolean","mode":"union"}), &[&c, &side]), 16.0, 1e-9);
    let l = run1(json!({"op":"cut","origin":[0.3,0,0],"normal":[1,0,0],"keep":"below"}), &[&d]);
    assert!(l.is_closed());
    let far = at(&c, [9.0, 0.0, 0.0]);
    assert!(try1(json!({"op":"boolean","mode":"intersection"}), &[&c, &far]).is_err());
    let open = run1(json!({"op":"plane","size":[1,1]}), &[]);
    let err = try1(json!({"op":"boolean","mode":"union"}), &[&c, &open]).unwrap_err().to_string();
    assert!(err.contains("input 1") && err.contains("repair"), "{err}");
    assert!(super::to_manifold(&c).is_ok() && super::to_manifold(&open).is_err());
}

#[test]
fn simplify_arrays_scatter_join() {
    let dense = run1(json!({"op":"box","size":[2,2,2],"segments":[8,8,8]}), &[]);
    let lean = run1(json!({"op":"simplify","tolerance":0.001}), &[&dense]);
    solid(&lean, 8.0, 1e-9);
    assert!(lean.faces.len() < 40 && tagged(&lean, "n.top") > 0, "{}", lean.faces.len());
    let ball = run1(json!({"op":"sphere","radius":1,"segments":64,"rings":32}), &[]);
    let coarse = run1(json!({"op":"simplify","tolerance":0.05}), &[&ball]);
    assert!(coarse.is_closed() && coarse.faces.len() < 1000);
    near(coarse.volume(), ball.volume(), 0.1);

    let c = cube(1.0);
    let row = run1(json!({"op":"array","count":3,"offset":[2,0,0]}), &[&c]);
    solid(&row, 3.0, 1e-12);
    near(size(&row).x, 5.0, 1e-12);
    let ring = run1(json!({"op":"radial_array","count":4}), &[&at(&c, [3.0, 0.0, 0.0])]);
    solid(&ring, 4.0, 1e-12);
    near(size(&ring).x, 7.0, 1e-9);
    near(size(&ring).y, 7.0, 1e-9);
    let ground = run1(json!({"op":"plane","size":[10,10]}), &[]);
    let dot = cube(0.1);
    let s = run1(json!({"op":"scatter","count":50,"seed":1,"scale":[1,2],"align":true}), &[&ground, &dot]);
    assert!(s.is_closed() && s.faces.len() == 300 && size(&s).x > 5.0 && size(&s).z <= 0.2 + 1e-9);
    assert_eq!(run1(json!({"op":"join"}), &[&c, &dot]).faces.len(), 12);
}

#[test]
fn deterministic() {
    let c = cube(2.0);
    let ball = run1(json!({"op":"sphere","radius":1.2}), &[]);
    let ops: [(Value, Vec<&Mesh>); 8] = [
        (json!({"op":"bevel","width":0.2,"segments":3}), vec![&c]),
        (json!({"op":"subdivide","levels":2}), vec![&c]),
        (json!({"op":"boolean","mode":"difference"}), vec![&c, &ball]),
        (json!({"op":"cut","origin":[0,0,0.1],"normal":[1,1,1],"keep":"above"}), vec![&ball]),
        (json!({"op":"simplify","tolerance":0.05}), vec![&ball]),
        (json!({"op":"repair"}), vec![&ball]),
        (json!({"op":"scatter","count":20,"seed":5}), vec![&ball, &c]),
        (json!({"op":"blob","shapes":[{"shape":"capsule","a":[0,0,0],"b":[1,1,1],"ra":0.4,"rb":0.2}]}), vec![]),
    ];
    for (op, inputs) in ops {
        let (a, b) = (run1(op.clone(), &inputs), run1(op.clone(), &inputs));
        assert!(a.pos == b.pos, "{op}");
        assert!(a.faces.iter().map(|f| (&f.v, &f.attr)).eq(b.faces.iter().map(|f| (&f.v, &f.attr))), "{op}");
    }
}

#[test]
fn bad_input_is_an_error() {
    let c = cube(1.0);
    let none: [&Mesh; 0] = [];
    let generators = [
        json!({"op":"box","size":[0,1,1]}),
        json!({"op":"box","size":[1,1,1],"segments":[0,1,1]}),
        json!({"op":"box","size":[1,1,1],"segments":[4000000000u32,4000000000u32,4000000000u32]}),
        json!({"op":"sphere","radius":-1}),
        json!({"op":"sphere","radius":1,"segments":100000,"rings":100000}),
        json!({"op":"cylinder","radius":1,"height":0}),
        json!({"op":"torus","radius":1,"tube":2}),
        json!({"op":"plane","size":[1,1],"segments":[100000,100000]}),
        json!({"op":"extrude_profile","points":[[0,0],[1,1],[1,0],[0,1]],"height":1}),
        json!({"op":"extrude_profile","points":[[0,0],[1,0]],"height":1}),
        json!({"op":"extrude_profile","points":[[0,0],[1,0],[0,1]],"holes":[[[5,5],[6,5],[5,6]]],"height":1}),
        json!({"op":"revolve","points":[[-1,0],[1,1]]}),
        json!({"op":"revolve","points":[[0,0],[0,1]]}),
        json!({"op":"sweep","path":[[0,0,0]]}),
        json!({"op":"sweep","path":[[0,0,0],[1,0,0],[0,0,0]]}),
        json!({"op":"loft","sections":[[[0,0,0],[1,0,0],[0,1,0]]]}),
        json!({"op":"blob","shapes":[]}),
        json!({"op":"blob","shapes":[{"shape":"ellipsoid","center":[0,0,0],"radii":[1,1,1]}],"resolution":9999}),
        json!({"op":"terrain","size":[1,1],"height":1,"feature":0}),
        json!({"op":"hull","points":[[0,0,0],[1,0,0],[0,1,0],[1,1,0]]}),
        json!({"op":"mesh","positions":[[0,0,0]],"faces":[[0,1,2]]}),
        json!({"op":"object","object":"x"}),
        json!({"op":"stored","mesh":"x"}),
    ];
    for op in generators {
        assert!(try1(op.clone(), &none).is_err(), "{op}");
    }
    let modifiers = [
        json!({"op":"extrude","select":{"tag":"nope"},"distance":1}),
        json!({"op":"inset","select":{},"width":0}),
        json!({"op":"bevel","width":-1}),
        json!({"op":"bevel","width":0.1,"segments":1000}),
        json!({"op":"subdivide","levels":30}),
        json!({"op":"cut","origin":[0,0,0],"normal":[0,0,0]}),
        json!({"op":"bridge","from":{"side":"top"},"to":{"side":"top"}}),
        json!({"op":"solidify","thickness":-1}),
        json!({"op":"array","count":0,"offset":[1,0,0]}),
        json!({"op":"array","count":1000000000,"offset":[1,0,0]}),
        json!({"op":"radial_array","count":3,"axis":[0,0,0]}),
        json!({"op":"smooth","strength":7}),
        json!({"op":"displace","strength":1,"feature":1,"octaves":0}),
        json!({"op":"sculpt","strokes":[{"brush":"grab","center":[0,0,0],"radius":0}]}),
        json!({"op":"simplify","tolerance":0}),
        json!({"op":"tag","select":{},"name":""}),
        json!({"op":"boolean","mode":"difference"}),
    ];
    for op in modifiers {
        assert!(try1(op.clone(), &[&c]).is_err(), "{op}");
    }
    let open = run1(json!({"op":"plane","size":[1,1]}), &[]);
    assert!(try1(json!({"op":"bevel","width":0.1}), &[&open]).is_err());
    assert!(try1(json!({"op":"simplify","tolerance":0.1}), &[&open]).is_err());
}

#[test]
fn bevel_never_folds() {
    let c = cube(2.0);
    let grid = run1(json!({"op":"box","size":[2,2,2],"segments":[2,2,2]}), &[]);
    let cyl = run1(json!({"op":"cylinder","radius":0.5,"height":4}), &[]);
    let drilled = run1(json!({"op":"boolean","mode":"difference"}), &[&c, &cyl]);
    let ico = run1(json!({"op":"sphere","radius":1,"segments":8,"rings":4}), &[]);
    let cone = run1(json!({"op":"cylinder","radius":1,"height":1,"top_radius":0,"segments":6}), &[]);
    let boss = run1(json!({"op":"extrude","select":{"side":"top"},"distance":1}), &[&grid]);
    let plane = run1(json!({"op":"plane","size":[2,2],"segments":[3,3]}), &[]);
    let midedge = run1(json!({"op":"cut","origin":[0,0,0],"normal":[1,0,0]}), &[&c]);
    let meshes = [&c, &grid, &drilled, &ico, &cone, &boss, &plane, &l_shape(), &midedge];
    let selects = [json!({}), json!({"sharper_than":20}), json!({"side":"top"}), json!({"along":[0,0,1]}), json!({"within":[[0,-9,-9],[9,9,9]]}), json!({"edges":[[0,1]]})];
    for m in meshes {
        for s in &selects {
            for seg in [1, 3] {
                // Selections that match nothing are errors; anything built must be sound.
                let Ok(o) = try1(json!({"op":"bevel","select":s,"width":0.08,"segments":seg}), &[m]) else { continue };
                if m.is_closed() {
                    let what = format!("{s} {seg} on {} faces", m.faces.len());
                    assert!(!super::to_manifold(&o).unwrap().has_self_intersections(), "folded: {what}");
                    near(o.volume(), m.volume(), 0.2);
                }
            }
        }
    }
}

#[test]
fn repair_keeps_cavities_and_turns_solids_outward() {
    let mut shell = run1(json!({"op": "box", "size": [2, 2, 2]}), &[]);
    let mut hole = run1(json!({"op": "box", "size": [1, 1, 1]}), &[]);
    hole.flip();
    shell.append(&hole);
    let mut lone = hole.clone();
    lone.pos.iter_mut().for_each(|p| p.x += 5.0);
    shell.append(&lone);
    let m = run1(json!({"op": "repair"}), &[&shell]);
    assert!((m.volume() - (8.0 - 1.0 + 1.0)).abs() < 1e-9, "{}", m.volume());
}

fn genus(m: &Mesh) -> i32 {
    crate::geom::to_manifold(m).unwrap().genus()
}

#[test]
fn text_and_helix() {
    let t = run1(json!({"op":"text","text":"VELUNE","size":2,"depth":0.5}), &[]);
    assert!(t.is_closed() && t.volume() > 1.0);
    let (lo, hi) = t.bounds().unwrap();
    near((lo + hi).length(), 0.0, 1e-9);
    near(hi.y - lo.y, 0.5, 1e-9);
    near(hi.z - lo.z, 2.0, 0.03); // round letters overshoot the cap height
    assert!(hi.x - lo.x > 5.0);
    assert!(tagged(&t, "n.front") > 0 && tagged(&t, "n.back") > 0 && tagged(&t, "n.side") > 0);
    let front = t.faces.iter().find(|f| f.attr.tags.contains("n.front")).unwrap();
    near(t.normal(front).y, -1.0, 1e-9);
    let o = run1(json!({"op":"text","text":"O"}), &[]);
    assert!(o.is_closed() && o.volume() > 0.0);
    assert_eq!(genus(&o), 1);
    // Thin bent faces: how they are cut into triangles decides whether they cross.
    let sign = run1(json!({"op":"text","text":"FORMA","size":0.8,"depth":0.2}), &[]);
    let sign = run1(json!({"op":"bevel","select":{"tag":"n.front"},"width":0.012}), &[&sign]);
    assert!(!to_manifold(&sign).unwrap().has_self_intersections());
    let i = run1(json!({"op":"text","text":"I"}), &[]);
    assert_eq!((i.faces.len(), genus(&i)), (6, 0));
    let two = run1(json!({"op":"text","text":"I\nI"}), &[]);
    near(size(&two).z, 2.4, 0.01);
    // Letters pushed into each other still give one clean solid.
    let tight = run1(json!({"op":"text","text":"OOO ñ@&8%","spacing":-0.3}), &[]);
    assert!(tight.is_closed() && !crate::geom::to_manifold(&tight).unwrap().has_self_intersections());
    for bad in ["", "  \n ", "a\u{4e00}b", &"a".repeat(501)] {
        assert!(try1(json!({"op":"text","text":bad}), &[]).is_err());
    }
    assert!(try1(json!({"op":"text","text":"\u{4e00}"}), &[]).unwrap_err().to_string().contains('\u{4e00}'));

    let h = run1(json!({"op":"helix","radius":2,"pitch":1,"turns":3,"tube":0.2,"segments":64,"tube_segments":48}), &[]);
    solid(&h, PI * 0.04 * 3.0 * (4.0 * PI).hypot(1.0), 0.01);
    near(h.bounds().unwrap().0.z, 0.0, 1e-12);
    assert_eq!((tagged(&h, "n.start"), tagged(&h, "n.end")), (1, 1));
    let cone = run1(json!({"op":"helix","radius":2,"pitch":1,"turns":2.5,"tube":0.1,"top_radius":0.5}), &[]);
    assert!(cone.is_closed() && cone.volume() > 0.0);
    assert!(try1(json!({"op":"helix","radius":1,"pitch":0,"turns":1,"tube":0.1}), &[]).is_err());
    assert!(try1(json!({"op":"helix","radius":1,"pitch":1,"turns":1e9,"tube":0.1}), &[]).is_err());
}

#[test]
fn arrays_in_spirals_and_on_paths() {
    let c = cube(1.0);
    let spiral = run1(json!({"op":"array","count":3,"offset":[0,0,1],"rotate":[0,0,90],"scale":0.5}), &[&at(&c, [2.0, 0.0, 0.0])]);
    let centre = |m: &Mesh, i: usize| m.pos[i * 8..(i + 1) * 8].iter().sum::<DVec3>() / 8.0;
    // M = translate(0,0,1) * rotZ(90) * 0.5 applied again and again.
    for (i, p) in [DVec3::new(2.0, 0.0, 0.0), DVec3::new(0.0, 1.0, 1.0), DVec3::new(-0.5, 0.0, 1.5)].iter().enumerate() {
        near(centre(&spiral, i).distance(*p), 0.0, 1e-12);
    }
    near(spiral.volume(), 1.0 + 0.125 + 1.0 / 64.0, 1e-12);
    assert!(try1(json!({"op":"array","count":3,"offset":[1,0,0],"scale":0}), &[&c]).is_err());

    let small = cube(0.1);
    let line = run1(json!({"op":"path_array","path":[[0,0,0],[4,0,0],[4,6,0]],"count":6}), &[&small]);
    for (i, p) in [[0.0, 0.0], [2.0, 0.0], [4.0, 0.0], [4.0, 2.0], [4.0, 4.0], [4.0, 6.0]].iter().enumerate() {
        near(centre(&line, i).distance(DVec3::new(p[0], p[1], 0.0)), 0.0, 1e-9);
    }
    let square = json!([[0,0,0],[1,0,0],[1,1,0],[0,1,0]]);
    let ring = run1(json!({"op":"path_array","path":square,"count":4,"closed":true}), &[&small]);
    near(centre(&ring, 3).distance(DVec3::Y), 0.0, 1e-9);
    // +X follows the path, also straight up.
    let arrow = at(&small, [1.0, 0.0, 0.0]);
    let up = run1(json!({"op":"path_array","path":[[0,0,0],[0,0,5]],"count":2}), &[&arrow]);
    near(centre(&up, 0).distance(DVec3::Z), 0.0, 1e-9);
    let curved = run1(json!({"op":"path_array","path":square,"count":9,"closed":true,"smooth":8}), &[&small]);
    assert_eq!(curved.faces.len(), 54);
    assert!(try1(json!({"op":"path_array","path":[[1,1,1]],"count":2}), &[&small]).is_err());
    assert!(try1(json!({"op":"path_array","path":square,"count":0}), &[&small]).is_err());
}

#[test]
fn lattice_remesh_and_fuse() {
    let c = cube(2.0);
    let l = run1(json!({"op":"lattice","radius":0.1,"sides":8}), &[&c]);
    assert!(l.is_closed() && l.volume() > 12.0 * 2.0 * 0.028 * 0.8 && l.volume() < 1.0, "{}", l.volume());
    assert_eq!(genus(&l), 5);
    let again = run1(json!({"op":"lattice","radius":0.1,"sides":8}), &[&c]);
    assert_eq!(l.pos, again.pos);
    assert!(try1(json!({"op":"lattice","radius":0}), &[&c]).is_err());
    let dense = run1(json!({"op":"box","size":[1,1,1],"segments":[60,60,60]}), &[]);
    assert!(try1(json!({"op":"lattice","radius":0.001}), &[&dense]).unwrap_err().to_string().contains("20000"));

    let a = run1(json!({"op":"sphere","radius":1,"segments":48,"rings":24}), &[]);
    let b = at(&a, [1.0, 0.2, 0.1]);
    let joined = run1(json!({"op":"join"}), &[&a, &b]);
    let truth = run1(json!({"op":"boolean","mode":"union"}), &[&a, &b]).volume();
    let r = run1(json!({"op":"remesh","size":0.08}), &[&joined]);
    assert!(r.faces.iter().all(|f| f.v.len() == 4) && tagged(&r, "n.surface") == r.faces.len());
    solid(&r, truth, 0.03);
    assert_eq!(r.pos, run1(json!({"op":"remesh","size":0.08}), &[&joined]).pos);
    solid(&run1(json!({"op":"remesh","size":0.1}), &[&c]), 8.0, 0.03);
    let err = try1(json!({"op":"remesh","size":0.001}), &[&c]).unwrap_err().to_string();
    assert!(err.contains("0.0078125"), "{err}");
    let open = run1(json!({"op":"plane","size":[1,1]}), &[]);
    assert!(try1(json!({"op":"remesh","size":0.1}), &[&open]).is_err());

    let trunk = run1(json!({"op":"cylinder","radius":0.3,"height":2}), &[]);
    let crown = at(&run1(json!({"op":"sphere","radius":1}), &[]), [0.0, 0.0, 1.5]);
    for parts in [[&c, &at(&c, [1.0, 1.0, 1.0])], [&trunk, &crown], [&c, &at(&c, [1.0, 0.0, 0.0])]] {
        let joined = run1(json!({"op":"join"}), &parts);
        let fused = run1(json!({"op":"boolean","mode":"union"}), &[&joined]);
        let two = run1(json!({"op":"boolean","mode":"union"}), &parts);
        solid(&fused, two.volume(), 1e-9);
        assert!(!crate::geom::to_manifold(&fused).unwrap().has_self_intersections());
        assert!(tagged(&fused, "n.top") == tagged(&two, "n.top"));
    }
}

/// The quick proof may say "I do not know", but never "clean" about something the exact test finds crossed.
#[test]
fn quick_contact_proof_is_never_wrong() {
    let at = |m: Mesh, v: DVec3, turn: f64| {
        let mut m = m;
        m.transform(&glam::DAffine3::from_scale_rotation_translation(DVec3::ONE, crate::doc::euler(DVec3::new(turn, turn * 0.7, 3.0)), v));
        m
    };
    let shape = |k: usize| match k % 4 {
        0 => generate::cuboid("n", [1.0; 3], [2, 2, 2]).unwrap(),
        1 => generate::sphere("n", 0.6, 16, 9).unwrap(),
        2 => generate::cylinder("n", 0.4, 1.2, None, 12).unwrap(),
        _ => generate::torus("n", 0.5, 0.2, 16, 8).unwrap(),
    };
    let (mut proven, mut crossed) = (0, 0);
    for i in 0..60 {
        let far = [0.0, 0.3, 0.5, 0.9, 1.0, 1.6][i % 6];
        let a = at(shape(i), DVec3::ZERO, 0.0);
        let b = at(shape(i / 4 + 1), DVec3::new(far, far * 0.31, 0.0), if i % 5 == 0 { 0.0 } else { i as f64 * 7.3 });
        let mut m = a;
        m.append(&b);
        let quick = apart_from_itself(&m);
        let exact = !to_manifold(&m).unwrap().has_self_intersections();
        assert!(!quick || exact, "case {i}: said clean, but it is crossed");
        proven += quick as u32;
        crossed += !exact as u32;
        // Folding a surface over itself.
        let bent = organic::deform(&shape(i), crate::op::Deform::Bend, crate::op::Axis::X, 60.0 * i as f64).unwrap();
        assert!(!apart_from_itself(&bent) || !to_manifold(&bent).unwrap().has_self_intersections(), "bend {i}");
    }
    assert!(proven >= 10 && crossed >= 30, "{proven} proven, {crossed} crossed");
    for k in 0..4 {
        assert!(apart_from_itself(&shape(k)), "a plain shape {k} is proven at once");
    }
}

/// A chain of cuts is made in one go; it has to give the solid that one cut after the other gives.
#[test]
fn cuts_in_one_go_equal_cuts_one_by_one() {
    let plate = Arc::new(Mesh { clean: true, ..generate::cuboid("p", [4.0, 2.0, 0.5], [1, 1, 1]).unwrap() });
    let tool = |i: usize| {
        let mut m = generate::cylinder("t", 0.3, 2.0, None, 20).unwrap();
        m.transform(&glam::DAffine3::from_translation(DVec3::new(i as f64 * 0.45 - 1.4, 0.1, 0.0)));
        m.clean = true;
        Arc::new(m)
    };
    let tools: Vec<_> = (0..7).map(tool).collect(); // neighbours overlap
    let mut step = plate.clone();
    for (i, t) in tools.iter().enumerate() {
        step = Arc::new(boolean(&["x", &format!("c{i}")], &[step, t.clone()], BoolMode::Difference).unwrap());
    }
    let names: Vec<String> = std::iter::once("x".to_string()).chain((0..7).map(|i| format!("c{i}"))).collect();
    let all: Vec<_> = std::iter::once(plate).chain(tools).collect();
    let once = boolean(&names.iter().map(|n| &n[..]).collect::<Vec<_>>(), &all, BoolMode::Difference).unwrap();
    assert!((once.volume() - step.volume()).abs() < 1e-9 && (once.area() - step.area()).abs() < 1e-9);
    let tags = |m: &Mesh| m.faces.iter().flat_map(|f| f.attr.tags.clone()).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(tags(&once), tags(&step));
    assert!(once.is_closed() && !to_manifold(&once).unwrap().has_self_intersections());
}

/// Working only near the line where two solids meet gives what the exact engine gives.
#[test]
fn crossing_equals_the_general_boolean() {
    use manifold_rust::types::{BooleanEngine, OpType};
    let mut seed = 11u64;
    let mut random = |a: f64, b: f64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        a + (b - a) * ((seed >> 33) as f64 / (1u64 << 31) as f64)
    };
    let shape = |k: usize| match k % 7 {
        0 => generate::sphere("t", 1.0, 24, 12).unwrap(),
        1 => cube(1.5),
        2 => l_shape(),
        3 => run1(json!({"op":"torus","radius":0.8,"tube":0.3,"segments":20,"tube_segments":9}), &[]),
        4 => generate::cylinder("t", 0.4, 3.0, Some(0.2), 11).unwrap(),
        5 => run1(json!({"op":"extrude_profile","points":[[-1,-1],[1,-1],[0,1.2]],"height":1.1,"twist":70,"segments":5}), &[]), // bent quads
        _ => run1(json!({"op":"array","count":3,"offset":[0.7,0,0]}), &[&generate::sphere("t", 0.3, 12, 7).unwrap()]),
    };
    let (mut direct, mut aligned, mut all) = (0, 0, 0);
    for i in 0..294 {
        // Every third pair is lined up, so that edges and corners meet exactly.
        let straight = i % 3 == 0;
        let turn = if straight { DVec3::ZERO } else { DVec3::new(random(-180.0, 180.0), random(-90.0, 90.0), random(0.0, 360.0)) };
        let at = DVec3::new(random(-0.9, 0.9), random(-0.9, 0.9), random(-0.9, 0.9));
        let at = if straight { (at * 4.0).round() / 4.0 } else { at };
        let (a, mut b) = (shape(i / 7), shape(i));
        b.transform(&glam::DAffine3::from_scale_rotation_translation(DVec3::ONE, crate::doc::euler(turn), at));
        let attrs: Vec<_> = a.faces.iter().chain(&b.faces).map(|f| f.attr.clone()).collect();
        for (mode, op) in [(BoolMode::Difference, OpType::Subtract), (BoolMode::Union, OpType::Add), (BoolMode::Intersection, OpType::Intersect)] {
            all += 1;
            let Some(m) = super::cross::combine(&a, &b, &attrs, mode) else { continue };
            direct += 1;
            aligned += usize::from(straight);
            let truth = to_manifold(&a).unwrap().boolean_with_engine(&to_manifold(&b).unwrap(), op, BooleanEngine::Robust);
            let mine = to_manifold(&m).unwrap();
            assert!((m.volume() - truth.volume()).abs() < 1e-7 && (mine.surface_area() - truth.surface_area()).abs() < 1e-6, "case {i} {mode:?}: volume {} {}, area {} {}", m.volume(), truth.volume(), mine.surface_area(), truth.surface_area());
            assert!(m.is_closed() && !mine.has_self_intersections() && mine.genus() == truth.genus(), "case {i} {mode:?}: genus {} {}, crosses itself {}", mine.genus(), truth.genus(), mine.has_self_intersections());
        }
    }
    assert!(direct > 600 && aligned > 60, "only {direct} of {all} cases went the short way, {aligned} of them lined up");
}

/// The shortcut for tools that pass through flat faces may pass, but its answers have to be those of the library.
#[test]
fn drilling_equals_the_general_boolean() {
    use manifold_rust::types::{BooleanEngine, OpType};
    let mut seed = 7u64;
    let mut random = |a: f64, b: f64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        a + (b - a) * ((seed >> 33) as f64 / (1u64 << 31) as f64)
    };
    let clean = |mut m: Mesh, at: DVec3, turn: DVec3| {
        m.transform(&glam::DAffine3::from_scale_rotation_translation(DVec3::ONE, crate::doc::euler(turn), at));
        m.clean = true;
        Arc::new(m)
    };
    let pipe = json!({"op":"revolve","points":[[0.15,-1],[0.3,-1],[0.3,1],[0.15,1]],"closed":true,"segments":12});
    let shape = |k: usize, r: f64| match k % 6 {
        0 => generate::cylinder("t", r, 2.0, None, 16).unwrap(),
        1 => generate::cuboid("t", [r, r * 1.7, 2.0], [1, 1, 1]).unwrap(),
        2 => generate::cylinder("t", r, 2.0, Some(r * 0.3), 9).unwrap(),
        3 => generate::sphere("t", r, 12, 7).unwrap(),
        4 => run1(pipe.clone(), &[]),
        _ => generate::cylinder("t", r, 0.6, None, 24).unwrap(), // blind, or free inside
    };
    let bases = [generate::cuboid("p", [4.0, 3.0, 0.8], [1, 1, 1]).unwrap(), l_shape(), generate::cylinder("p", 2.0, 0.8, None, 7).unwrap()];
    let mut direct = 0;
    for i in 0..300 {
        let a = clean(bases[i % 3].clone(), DVec3::ZERO, DVec3::ZERO);
        let straight = i % 4 == 0;
        let tools = (0..1 + i % 3).map(|k| {
            let turn = if straight { DVec3::ZERO } else { DVec3::new(random(-50.0, 50.0), random(-50.0, 50.0), random(0.0, 90.0)) };
            clean(shape(i / 3 + k, random(0.05, 0.4)), DVec3::new(random(-1.6, 1.6), random(-1.2, 1.2), random(-0.3, 0.8)), turn)
        });
        let all: Vec<_> = std::iter::once(a).chain(tools).collect();
        if !super::contact::boxes_apart(all[1..].iter().filter_map(|m| m.bounds()).collect()) {
            continue;
        }
        let attrs: Vec<_> = all.iter().flat_map(|m| m.faces.iter().map(|f| f.attr.clone())).collect();
        for (cut, op) in [(true, OpType::Subtract), (false, OpType::Add)] {
            let Some(m) = super::drill::drill(&all, &attrs, cut) else { continue };
            direct += 1;
            let truth = all[1..].iter().fold(to_manifold(&all[0]).unwrap(), |s, t| s.boolean_with_engine(&to_manifold(t).unwrap(), op, BooleanEngine::Robust));
            let mine = to_manifold(&m).unwrap();
            assert!((m.volume() - truth.volume()).abs() < 1e-9 && (m.area() - truth.surface_area()).abs() < 1e-8, "case {i}, cut {cut}: {} {}", m.volume(), truth.volume());
            assert!(m.is_closed() && !mine.has_self_intersections() && mine.genus() == truth.genus(), "case {i}, cut {cut}");
        }
    }
    assert!(direct > 100, "only {direct} cases went the short way");
}

#[test]
fn a_plain_box_can_be_worked_like_clay() {
    let cube = run1(json!({"op":"box","size":[1,1,1]}), &[]);
    let strokes = |n: usize| (0..n).map(|i| json!({"brush":(["grab","smooth","inflate","pinch"][i % 4]),"center":[(0.1 * i as f64 - 0.2),0,0.5],"radius":0.3,"strength":0.1,"offset":[0,0,0.2],"detail":0.05})).collect::<Vec<_>>();
    let m = run1(json!({"op":"sculpt","strokes":strokes(4)}), &[&cube]);
    assert!(m.is_closed() && m.faces.len() > 300 && m.faces.len() < 5000, "{}", m.faces.len());
    assert!(m.bounds().unwrap().1.z > 0.6);
    // Far from the brush nothing changes, and faces remember who made them.
    assert!(m.faces.iter().any(|f| f.v.len() >= 4 && m.normal(f).z < -0.99));
    assert!(m.faces.iter().all(|f| !f.attr.tags.is_empty()));
    let edges = m.edges();
    let longest = edges.list.iter().map(|e| (m.pos[e.0 as usize], m.pos[e.1 as usize])).filter(|(a, b)| ((*a + *b) / 2.0).distance(DVec3::new(0.0, 0.0, 0.6)) < 0.15);
    assert!(longest.map(|(a, b)| a.distance(b)).fold(0.0, f64::max) < 0.12);

    // Stroke after stroke gives the same as all at once.
    let (ev, mut doc) = (crate::eval::Evaluator::default(), crate::doc::Document::default());
    let mut go = |c: Value| crate::command::apply(&mut doc, &ev, crate::command::parse(&c).unwrap()).unwrap();
    go(json!({"cmd":"add_object","id":"c","nodes":[{"op":"box","size":[1,1,1]},{"op":"sculpt","id":"s","strokes":strokes(1)}]}));
    let mut last = vec![];
    for n in 2..9 {
        crate::command::apply(&mut doc, &ev, crate::command::parse(&json!({"cmd":"update_node","object":"c","node":"s","set":{"strokes":strokes(n)}})).unwrap()).unwrap();
        last = ev.pass(&doc).unwrap().object("c").unwrap().1.pos.clone();
    }
    assert_eq!(last, crate::eval::Evaluator::default().pass(&doc).unwrap().object("c").unwrap().1.pos);
}
