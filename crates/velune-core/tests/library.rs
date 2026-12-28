//! Every piece of the library arrives whole, stands on the ground and belongs to itself.
use serde_json::{Value, json};
use velune_core::pieces;
use velune_core::session::{Actor, Session};

fn agent() -> Actor {
    Actor::Agent("test".into())
}

#[test]
fn every_piece_is_sound() {
    let mut wrong = vec![];
    for p in pieces::list().as_array().unwrap() {
        let id = p["id"].as_str().unwrap();
        let mut s = Session::default();
        if let Err(e) = s.call(&agent(), "apply", json!({"commands": [{"cmd": "add_piece", "piece": id}]})) {
            wrong.push(format!("{id}: {e:#}"));
            continue;
        }
        let pass = s.pass().unwrap();
        let boxes = s.doc().objects.keys().filter_map(|o| velune_core::inspect::world_bounds(&pass, o).unwrap());
        let (lo, hi) = boxes.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))).unwrap();
        let faces: usize = s.doc().objects.keys().filter_map(|o| pass.object(o).ok()).map(|m| m.1.faces.len()).sum();
        println!("{id:14} {:.2} x {:.2} x {:.2}  from {:.3}, {faces} faces", hi.x - lo.x, hi.y - lo.y, hi.z - lo.z, lo.z);
        if lo.z.abs() > 0.012 && !["tree", "palm", "pine", "cloud"].contains(&id) {
            wrong.push(format!("{id} starts at {:.3}", lo.z));
        }
        if faces > 40_000 {
            wrong.push(format!("{id} has {faces} faces"));
        }
        let issues: Value = s.call(&agent(), "validate", Value::Null).unwrap()["issues"].clone();
        for i in issues.as_array().unwrap() {
            wrong.push(format!("{id}: {i}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn copies_do_not_share_parts() {
    let mut s = Session::default();
    let put = |id: &str, x: f64| json!({"cmd": "add_piece", "piece": "person", "id": id, "position": [x, 0, 0]});
    s.call(&agent(), "apply", json!({"commands": [put("ana", 0.0), put("leo", 2.0), {"cmd": "add_piece", "piece": "rock"}]})).unwrap();
    let doc = s.doc();
    let body = &doc.objects["leo_body"];
    assert_eq!(body.parent.as_deref(), Some("leo"));
    assert!(!body.rig.is_empty() && body.rig.iter().all(|b| b.id.starts_with("leo_")));
    assert_eq!(doc.objects["leo_spine"].parent.as_deref(), Some("leo_hips"));
    // A piece of one object comes without a group around it.
    assert!(matches!(doc.objects["rock"].kind, velune_core::doc::Kind::Mesh { .. }));
}

#[test]
fn distances_are_exact_near_and_far() {
    let mut s = Session::default();
    let ball = |id: &str, x: f64| json!({"cmd": "add_object", "id": id, "position": [x, 0, 1], "nodes": [{"op": "sphere", "radius": 0.5, "segments": 64, "rings": 32}]});
    let slab = json!({"cmd": "add_object", "id": "slab", "position": [0, 0, -2], "nodes": [{"op": "box", "size": [40, 40, 1]}]});
    s.call(&agent(), "apply", json!({"commands": [ball("a", 0.0), ball("b", 30.0), ball("c", 0.7), slab]})).unwrap();
    let mut gap = |x: &str, y: &str| s.call(&agent(), "measure", json!({"from": {"object": x}, "to": {"object": y}})).unwrap()["surface_gap"].as_f64().unwrap();
    assert!((gap("a", "b") - 29.0).abs() < 1e-3);
    // The middle of a big face is far from all its corners.
    assert!((gap("a", "slab") - 2.0).abs() < 1e-3);
    assert_eq!(gap("a", "c"), 0.0);
}
