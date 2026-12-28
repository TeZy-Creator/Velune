//! What physics promises, measured on finished runs.
use glam::DVec3;
use serde_json::{Value, json};
use velune_core::session::{Actor, Session};
use velune_core::{anim, inspect};

fn apply(s: &mut Session, commands: Value) -> Value {
    s.call(&Actor::Agent("bot".into()), "apply", json!({"commands": commands})).unwrap()
}

/// World box of an object at a time.
fn bounds(s: &Session, id: &str, t: f64) -> (DVec3, DVec3) {
    let now = anim::at(s.doc(), s.evaluator(), t).unwrap();
    inspect::world_bounds(&s.evaluator().pass(&now).unwrap(), id).unwrap().unwrap()
}

fn volume(s: &Session, id: &str, t: f64) -> f64 {
    let now = anim::at(s.doc(), s.evaluator(), t).unwrap();
    s.evaluator().pass(&now).unwrap().object(id).unwrap().1.volume()
}

#[test]
fn solids_fall_bounce_and_rest() {
    let mut s = Session::default();
    apply(&mut s, json!([
        {"cmd": "add_object", "id": "table", "nodes": [{"op": "box", "size": [2, 2, 0.1]}], "position": [0, 0, 0.95]},
        {"cmd": "add_object", "id": "ball", "nodes": [{"op": "sphere", "radius": 0.1}], "position": [0, 0, 3]},
        {"cmd": "add_object", "id": "box", "nodes": [{"op": "box", "size": [0.2, 0.2, 0.2]}], "position": [0.5, 0, 1.6], "rotation": [20, 30, 0]},
        {"cmd": "add_object", "id": "late", "nodes": [{"op": "box", "size": [0.2, 0.2, 0.2]}], "position": [3, 0, 1]},
        {"cmd": "physics", "ids": ["ball"], "set": {"body": "solid", "bounce": 0.8}},
        {"cmd": "physics", "ids": ["box"], "set": {"body": "solid"}},
        {"cmd": "physics", "ids": ["late"], "set": {"body": "solid", "start": 2}},
    ]));
    assert_eq!(s.doc().timeline.duration, 5.0);
    // Free fall: 2 m from the ball to the table take 0.62 s; after half of that it is 0.47 m lower.
    assert!((bounds(&s, "ball", 0.3).0.z - (2.9 - 0.5 * 9.81 * 0.09)).abs() < 0.03);
    let highest = (8..14).map(|i| bounds(&s, "ball", i as f64 * 0.1).0.z).fold(0.0, f64::max);
    assert!(highest > 1.7, "the ball comes back up, to {highest}");
    let (lo, hi) = bounds(&s, "box", 5.0);
    assert!((lo.z - 1.0).abs() < 0.01 && (hi.z - 1.2).abs() < 0.01, "the box lies flat on the table: {lo} {hi}");
    assert_eq!(bounds(&s, "late", 1.9).0.z, 0.9);
    assert!(bounds(&s, "late", 5.0).0.z.abs() < 0.01, "without a table it falls to the ground");
    // At rest nothing has moved.
    assert_eq!(inspect::world_bounds(&s.pass().unwrap(), "ball").unwrap().unwrap().0.z, 2.9);
}

#[test]
fn a_group_falls_in_one_piece() {
    let mut s = Session::default();
    apply(&mut s, json!([
        {"cmd": "add_object", "id": "stool", "kind": "group", "position": [0, 0, 1], "rotation": [25, 0, 0]},
        {"cmd": "add_object", "id": "seat", "parent": "stool", "nodes": [{"op": "box", "size": [0.5, 0.5, 0.05]}]},
        {"cmd": "add_object", "id": "leg", "parent": "stool", "nodes": [{"op": "cylinder", "radius": 0.05, "height": 0.4}]},
        {"cmd": "place", "id": "leg", "at": "top", "to": {"object": "seat", "at": "bottom"}},
        {"cmd": "physics", "ids": ["stool"], "set": {"body": "solid"}},
    ]));
    let gap = |t: f64| {
        let now = anim::at(s.doc(), s.evaluator(), t).unwrap();
        let p = s.evaluator().pass(&now).unwrap();
        (p.world("seat").unwrap().inverse() * p.world("leg").unwrap()).translation
    };
    assert!(gap(0.0).distance(gap(3.0)) < 1e-4, "the parts stay together");
    assert!(bounds(&s, "stool", 3.0).0.z.abs() < 0.02);
}

#[test]
fn cloth_hangs_and_drapes() {
    let mut s = Session::default();
    apply(&mut s, json!([
        {"cmd": "add_object", "id": "ball", "nodes": [{"op": "sphere", "radius": 0.4}], "position": [0, 0, 0.8]},
        {"cmd": "add_object", "id": "sheet", "nodes": [{"op": "plane", "size": [1.6, 1.6]}], "position": [0.05, 0, 1.5]},
        {"cmd": "add_object", "id": "flag", "nodes": [{"op": "plane", "size": [1, 1]}], "position": [4, 0, 2]},
        {"cmd": "physics", "ids": ["sheet"], "set": {"body": "cloth"}},
        {"cmd": "physics", "ids": ["flag"], "set": {"body": "cloth", "pin": "left"}},
    ]));
    let (lo, hi) = bounds(&s, "sheet", 4.0);
    assert!((1.2..1.23).contains(&hi.z), "it lies on the ball: {hi}");
    assert!(lo.z > 0.0 && lo.z < 0.7, "and hangs down: {lo}");
    let (lo, hi) = bounds(&s, "flag", 5.0);
    assert!((hi.z - 2.0).abs() < 0.02 && (0.98..1.12).contains(&(2.0 - lo.z)), "a metre of cloth stays about a metre: {lo} {hi}");
    // Nothing of the sheet is inside the ball.
    let now = anim::at(s.doc(), s.evaluator(), 4.0).unwrap();
    let pass = s.evaluator().pass(&now).unwrap();
    let m = pass.world("sheet").unwrap();
    let least = pass.object("sheet").unwrap().1.pos.iter().map(|&p| m.transform_point3(p).distance(DVec3::new(0.0, 0.0, 0.8))).fold(9.0, f64::min);
    assert!(least > 0.398, "{least}");
}

#[test]
fn water_stays_in_its_glass_and_keeps_its_volume() {
    let mut s = Session::default();
    apply(&mut s, json!([
        {"cmd": "add_object", "id": "glass", "nodes": [{"op": "revolve", "points": [[0, 0], [0.05, 0], [0.06, 0.15], [0.056, 0.15], [0.046, 0.005], [0, 0.005]], "segments": 48}]},
        {"cmd": "add_object", "id": "water", "nodes": [{"op": "cylinder", "radius": 0.035, "height": 0.1}], "position": [0, 0, 0.075]},
        {"cmd": "physics", "ids": ["water"], "set": {"body": "liquid", "detail": 0.5}},
        {"cmd": "set_timeline", "duration": 2.5},
    ]));
    assert_eq!(s.doc().objects["water"].material.as_deref(), Some("water"));
    let (lo, hi) = bounds(&s, "water", 2.5);
    assert!(lo.x > -0.0605 && hi.x < 0.0605 && lo.z > 0.0 && hi.z < 0.1, "{lo} {hi}");
    let (start, end) = (volume(&s, "water", 0.0), volume(&s, "water", 2.5));
    assert!((0.8..1.2).contains(&(end / start)), "{start} {end}");
    assert!((start / 3.848e-4 - 1.0).abs() < 0.15, "{start}");
}

#[test]
fn honey_is_slower_than_water_and_wood_floats() {
    let mut s = Session::default();
    let drop = |id: &str, x: f64, thick: f64| json!([
        {"cmd": "add_object", "id": id, "nodes": [{"op": "cylinder", "radius": 0.1, "height": 0.2}], "position": [x, 0, 0.1]},
        {"cmd": "physics", "ids": [id], "set": {"body": "liquid", "viscosity": thick, "detail": 0.5}},
        {"cmd": "set_timeline", "duration": 0.6}]);
    apply(&mut s, drop("water", 0.0, 0.0));
    apply(&mut s, drop("honey", 5.0, 0.7));
    let height = |id: &str| bounds(&s, id, 0.6).1.z;
    assert!(height("honey") > height("water") * 1.5, "{} {}", height("honey"), height("water"));

    let mut s = Session::default();
    apply(&mut s, json!([
        {"cmd": "add_object", "id": "tub", "nodes": [{"id": "a", "op": "box", "size": [0.6, 0.6, 0.5]}, {"id": "b", "op": "box", "size": [0.5, 0.5, 0.5]},
            {"op": "transform", "id": "c", "inputs": ["b"], "translate": [0, 0, 0.05]}, {"op": "boolean", "mode": "difference", "inputs": ["a", "c"]}], "position": [0, 0, 0.25]},
        {"cmd": "add_object", "id": "water", "nodes": [{"op": "box", "size": [0.48, 0.48, 0.25]}], "position": [0, 0, 0.18]},
        {"cmd": "add_object", "id": "wood", "nodes": [{"op": "sphere", "radius": 0.07}], "position": [0.05, 0, 0.45]},
        {"cmd": "add_object", "id": "steel", "nodes": [{"op": "sphere", "radius": 0.05}], "position": [-0.12, 0, 0.45]},
        {"cmd": "add_object", "id": "plank", "nodes": [{"op": "box", "size": [0.12, 0.12, 0.06]}], "position": [0.1, 0.15, 0.081]},
        {"cmd": "physics", "ids": ["plank"], "set": {"body": "solid", "density": 0.5}},
        {"cmd": "physics", "ids": ["water"], "set": {"body": "liquid", "detail": 0.5}},
        {"cmd": "physics", "ids": ["wood"], "set": {"body": "solid", "density": 0.4}},
        {"cmd": "physics", "ids": ["steel"], "set": {"body": "solid", "density": 7.8}},
        {"cmd": "set_timeline", "duration": 3},
    ]));
    assert!(bounds(&s, "wood", 3.0).0.z > 0.12, "wood floats: {}", bounds(&s, "wood", 3.0).0.z);
    assert!(bounds(&s, "plank", 3.0).0.z > 0.12, "so does a plank that lay flat on the ground: {}", bounds(&s, "plank", 3.0).0.z);
    let highest = (0..30).map(|i| bounds(&s, "plank", i as f64 * 0.1).1.z).fold(0.0, f64::max);
    assert!(highest < 0.45, "without jumping out: {highest}");
    assert!(bounds(&s, "steel", 3.0).0.z < 0.07, "steel sinks: {}", bounds(&s, "steel", 3.0).0.z);
}

#[test]
fn runs_repeat_exactly_and_can_be_frozen() {
    let make = || {
        let mut s = Session::default();
        apply(&mut s, json!([
            {"cmd": "repeat", "for": "i", "count": 12, "commands": [
                {"cmd": "add_object", "id": "b{i}", "nodes": [{"op": "box", "size": [0.2, 0.2, 0.2]}], "position": ["=0.07*(i%3)", 0, "=0.2+i*0.25"]},
                {"cmd": "physics", "ids": ["b{i}"], "set": {"body": "solid", "start": "=i*0.01"}}]},
            {"cmd": "add_object", "id": "sheet", "nodes": [{"op": "plane", "size": [1, 1]}], "position": [0, 0, 3.5]},
            {"cmd": "physics", "ids": ["sheet"], "set": {"body": "cloth", "detail": 0.5}},
        ]));
        s
    };
    let (mut a, b) = (make(), make());
    for id in ["b11", "sheet"] {
        assert_eq!(bounds(&a, id, 4.0), bounds(&b, id, 4.0));
    }
    let (box_then, sheet_then) = (bounds(&a, "b11", 4.0), bounds(&a, "sheet", 4.0));
    apply(&mut a, json!([{"cmd": "freeze", "ids": ["b11", "sheet"], "t": 4}]));
    let close = |x: (DVec3, DVec3), y: (DVec3, DVec3)| x.0.distance(y.0) < 1e-5 && x.1.distance(y.1) < 1e-5;
    let rest = |id: &str| inspect::world_bounds(&a.pass().unwrap(), id).unwrap().unwrap();
    assert!(close(rest("b11"), box_then) && close(rest("sheet"), sheet_then));
    assert!(a.doc().objects["sheet"].physics.is_none());
    // Saved, opened, and still with its history.
    let path = std::env::temp_dir().join(format!("velune_physics_{}.velune", std::process::id()));
    a.save_to(&path).unwrap();
    let mut c = Session::default();
    c.call(&Actor::Human, "open", json!({"path": path})).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(c.doc().same(a.doc()));
    assert_eq!(c.call(&Actor::Human, "history", Value::Null).unwrap()["done"].as_array().unwrap().len(), 2);
}

#[test]
fn impossible_physics_is_refused_at_once() {
    let mut s = Session::default();
    apply(&mut s, json!([{"cmd": "add_object", "id": "sheet", "nodes": [{"op": "plane", "size": [1, 1]}]}, {"cmd": "add_object", "id": "lamp", "kind": "light"}]));
    for (id, set, says) in [("sheet", json!({"body": "liquid"}), "closed"), ("sheet", json!({"body": "solid", "bounce": 3}), "bounce"), ("lamp", json!({"body": "solid"}), "only meshes"),
        ("sheet", json!({"body": "cloth", "pin": {"tag": "nowhere"}}), "pin"), ("sheet", json!({"body": "jelly"}), "jelly")] {
        let e = s.call(&Actor::Human, "apply", json!({"commands": [{"cmd": "physics", "ids": [id], "set": set}]})).unwrap_err();
        assert!(format!("{e:#}").contains(says), "{e:#}");
    }
}
