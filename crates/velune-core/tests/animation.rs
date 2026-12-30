//! Motion: values over time, recording, bones, playback data and what happens when things go away.
use velune_core::session::{Actor, Session};
use velune_core::view;
use serde_json::{Value, json};

fn bot() -> Actor {
    Actor::Agent("bot".into())
}

fn ok(s: &mut Session, commands: Value) -> Value {
    s.call(&bot(), "apply", json!({"commands": commands})).unwrap_or_else(|e| panic!("{e:#}"))
}

fn err(s: &mut Session, commands: Value) -> String {
    format!("{:#}", s.call(&bot(), "apply", json!({"commands": commands})).expect_err("should have been refused"))
}

fn at(s: &mut Session, id: &str, t: f64) -> Value {
    s.call(&bot(), "inspect", json!({"object": id, "time": t})).unwrap_or_else(|e| panic!("{e:#}"))
}

fn near(a: &Value, b: f64) {
    assert!((a.as_f64().unwrap() - b).abs() < 2e-3, "{a} is not {b}");
}

fn cube(id: &str) -> Value {
    json!({"cmd": "add_object", "id": id, "nodes": [{"op": "box", "size": [1, 1, 1]}]})
}

#[test]
fn keys_formulas_and_easing() {
    let mut s = Session::default();
    ok(&mut s, json!([
        cube("a"), cube("b"), cube("c"),
        {"cmd": "animate", "target": "a.position.x", "keys": [[0, 0], [1, 2], [2, 4], [3, 0, "linear"]]},
        {"cmd": "animate", "target": "b.position", "value": ["=cos(t*90)", "=sin(t*90)", 5]},
        {"cmd": "animate", "target": "c.position.z", "keys": [[0, 0], [1, 1, "linear"]], "repeat": true}
    ]));
    near(&at(&mut s, "a", 1.0)["min"][0], 1.5);
    near(&at(&mut s, "a", 2.5)["min"][0], 1.5);
    // Flows through the key at 1 s instead of stopping there: halfway between 0 and 2 it is behind a straight line.
    assert!(at(&mut s, "a", 0.5)["min"][0].as_f64().unwrap() < 0.49);
    near(&at(&mut s, "b", 1.0)["min"][1], 0.5);
    near(&at(&mut s, "c", 2.25)["min"][2], -0.25);
    // At rest nothing has moved.
    let rest = s.call(&bot(), "inspect", json!({"object": "a"})).unwrap();
    assert_eq!(rest["min"][0], -0.5);
    assert_eq!(rest["animation"]["a.position.x"]["keys"].as_array().unwrap().len(), 4);
    assert_eq!(s.call(&bot(), "scene", Value::Null).unwrap()["timeline"]["duration"], 3.0);
}

#[test]
fn everything_can_move() {
    let mut s = Session::default();
    ok(&mut s, json!([
        {"cmd": "set_param", "name": "open", "value": 0.2},
        {"cmd": "add_object", "id": "door", "material": "glass", "nodes": [{"op": "box", "size": ["=open", 1, 1]}, {"op": "bevel", "width": 0.02}]},
        {"cmd": "add_object", "id": "sign", "nodes": [{"op": "text", "text": "VELUNE", "size": 1}, {"op": "bevel", "select": {"tag": "text1.front"}, "width": 0.005}]},
        {"cmd": "add_object", "id": "lamp", "kind": "light", "light": {"light": "point"}},
        {"cmd": "add_object", "id": "cam", "kind": "camera", "position": [0, -5, 0]},
        {"cmd": "animate", "target": "param:open", "keys": [[0, 0.2], [1, 0.8]]},
        {"cmd": "animate", "target": "material:glass.color", "keys": [[0, "#000000"], [1, "#ffffff", "linear"]]},
        {"cmd": "animate", "target": "lamp.intensity", "value": "=10+t"},
        {"cmd": "animate", "target": "environment:sun_elevation", "keys": [[0, 10], [2, 60]]},
        {"cmd": "animate", "target": "door.position", "keys": [[0, [0, 0, 0]], [1, [3, 0, 0]]]},
        {"cmd": "animate", "target": "cam.look_at", "value": "door"},
        {"cmd": "motion", "ids": ["sign"], "motion": "type", "duration": 1.0}
    ]));
    near(&at(&mut s, "door", 1.0)["size"][0], 0.8);
    let shown = |s: &mut Session, t: f64| s.view(None, Some(t)).unwrap();
    let v = shown(&mut s, 1.0);
    assert_eq!(v["materials"]["glass"]["color"], "#ffffff");
    assert_eq!(shown(&mut s, 0.5)["materials"]["glass"]["color"], "#808080");
    near(&v["cameras"][0]["matrix"][8], -3.0 / 34f64.sqrt());
    assert_eq!(v["lights"][1]["intensity"], 11.0);
    assert_ne!(v["lights"][0]["matrix"], shown(&mut s, 0.0)["lights"][0]["matrix"]);
    // Two of five letters, and they stand where they stand in the full word.
    let (part, all) = (at(&mut s, "sign", 0.4), at(&mut s, "sign", 1.0));
    assert_eq!(part["min"][0], all["min"][0]);
    assert!(part["max"][0].as_f64().unwrap() < all["max"][0].as_f64().unwrap() / 2.0);
}

#[test]
fn mistakes_are_refused_when_made() {
    let mut s = Session::default();
    ok(&mut s, json!([cube("a"), cube("b"), {"cmd": "place", "id": "b", "at": "bottom", "to": {"object": "a", "at": "top"}}]));
    for (target, value, says) in [
        ("a.positoin", json!(1), "nothing" ),
        ("ghost.position.x", json!(1), "no object 'ghost'"),
        ("a.position", json!(3), "three numbers"),
        ("b.position.x", json!(3), "offset"),
        ("a/box1.size", json!([1, -1, 1]), "size"),
        ("environment:fog", json!(-4), "fog"),
        ("a.position.x", json!("=nope*2"), "nope"),
    ] {
        let e = err(&mut s, json!([{"cmd": "animate", "target": target, "keys": [[0, value]]}]));
        assert!(says == "nothing" && e.contains("position rotation scale") || e.contains(says), "{target}: {e}");
    }
    assert!(err(&mut s, json!([{"cmd": "animate", "target": "a.scale", "keys": [[1, 1], [1, 2]]}])).contains("different"));
    assert!(err(&mut s, json!([{"cmd": "set_param", "name": "t", "value": 1}])).contains("time"));
    assert!(err(&mut s, json!([{"cmd": "pose", "t": 1, "commands": [cube("x")]}])).contains("pose records"));
    // Growing from nothing is fine.
    ok(&mut s, json!([{"cmd": "motion", "ids": ["a", "b"], "motion": "pop", "stagger": 0.2}]));
}

#[test]
fn posing_records_keys_and_respects_axes() {
    let mut s = Session::default();
    ok(&mut s, json!([cube("a"), {"cmd": "pose", "t": 1, "commands": [{"cmd": "transform_objects", "ids": ["a"], "translate": [2, 0, 0]}]}]));
    near(&at(&mut s, "a", 0.0)["min"][0], -0.5);
    near(&at(&mut s, "a", 1.0)["min"][0], 1.5);
    let rest = s.call(&bot(), "inspect", json!({"object": "a"})).unwrap();
    assert_eq!(rest["min"][0], -0.5, "the resting place stays");
    // At the start, something that does not move simply changes.
    ok(&mut s, json!([cube("still"), {"cmd": "pose", "t": 0, "commands": [{"cmd": "update_object", "id": "still", "position": [4, 0, 0]}]}]));
    assert_eq!(s.doc().timeline.tracks.len(), 1);
    near(&at(&mut s, "still", 0.5)["min"][0], 3.5);
    ok(&mut s, json!([
        cube("b"),
        {"cmd": "animate", "target": "b.position.z", "keys": [[0, 0], [2, 2, "linear"]]},
        {"cmd": "pose", "t": 1, "commands": [{"cmd": "transform_objects", "ids": ["b"], "translate": [0, 0, 3]}], "ease": "linear"}
    ]));
    near(&at(&mut s, "b", 1.0)["min"][2], 3.5);
    near(&at(&mut s, "b", 2.0)["min"][2], 1.5);
    // A loop keeps its length, and stays closed.
    ok(&mut s, json!([
        cube("c"),
        {"cmd": "animate", "target": "c.position.z", "keys": [[0, 0], [0.5, 1], [1, 0]], "repeat": true},
        {"cmd": "pose", "t": 3.25, "commands": [{"cmd": "update_object", "id": "c", "position": [0, 0, 5]}]},
        {"cmd": "pose", "t": 2, "commands": [{"cmd": "update_object", "id": "c", "position": [0, 0, 2]}]}
    ]));
    let keys = serde_json::to_value(&s.doc().timeline.tracks["c.position.z"].keys).unwrap();
    assert_eq!(keys, json!([[0.0, 2.0, "smooth"], [0.25, 5.0, "smooth"], [0.5, 1, "smooth"], [1.0, 2.0, "smooth"]]));
}

/// A bar with two joints: turning the second bends the far end and leaves the near end.
fn arm(s: &mut Session) {
    ok(s, json!([
        {"cmd": "add_object", "id": "arm", "nodes": [{"op": "box", "size": [2, 0.2, 0.2], "segments": [20, 1, 1]}]},
        {"cmd": "add_object", "id": "upper", "kind": "group", "position": [-1, 0, 0]},
        {"cmd": "add_object", "id": "lower", "kind": "group", "parent": "upper", "position": [1, 0, 0]},
        {"cmd": "rig", "id": "arm", "bones": ["upper", "lower"]},
        {"cmd": "animate", "target": "lower.rotation.y", "keys": [[0, 0], [1, -90]]}
    ]));
}

#[test]
fn bones_bend_a_mesh() {
    let mut s = Session::default();
    arm(&mut s);
    let rest = at(&mut s, "arm", 0.0);
    assert_eq!((&rest["min"][0], &rest["max"][2]), (&json!(-1.0), &json!(0.1)));
    let bent = at(&mut s, "arm", 1.0);
    near(&bent["min"][0], -1.0);
    near(&bent["max"][2], 1.0);
    assert!(err(&mut s, json!([{"cmd": "delete_objects", "ids": ["lower"]}])).contains("bone of 'arm'"));
    // A copy of the whole thing has its own bones and motion.
    ok(&mut s, json!([
        {"cmd": "add_object", "id": "robot", "kind": "group"},
        {"cmd": "update_object", "id": "arm", "parent": "robot"}, {"cmd": "update_object", "id": "upper", "parent": "robot"},
        {"cmd": "duplicate", "id": "robot", "offset": [0, 5, 0]}
    ]));
    let copy = at(&mut s, "arm_2", 1.0);
    near(&copy["max"][2], 1.0);
    near(&copy["min"][1], 4.9);
}

fn head(bytes: &[u8]) -> (Value, Vec<f32>) {
    let n = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
    let data = bytes[4 + n..].chunks(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
    (serde_json::from_slice(&bytes[4..4 + n]).unwrap(), data)
}

#[test]
fn baking_keeps_only_what_changes() {
    let mut s = Session::default();
    arm(&mut s);
    ok(&mut s, json!([
        cube("still"), cube("mover"), cube("grower"), {"cmd": "update_object", "id": "still", "position": [0, 0, 3]},
        {"cmd": "motion", "ids": ["mover"], "motion": "spin", "duration": 1},
        {"cmd": "animate", "target": "grower/box1.size", "keys": [[0, [1, 1, 1]], [0.5, [1, 1, 2]]]},
        {"cmd": "animate", "target": "still.visible", "keys": [[0, true], [0.5, false]]}
    ]));
    let (bytes, shapes) = view::bake(s.evaluator(), s.doc()).unwrap();
    let (v, data) = head(&bytes);
    assert_eq!(v["frames"], 31);
    let object = |id: &str| v["objects"].as_array().unwrap().iter().find(|o| o["id"] == id).unwrap().clone();
    assert!(object("still")["path"].is_null() && object("still")["shapes"].as_array().unwrap().len() == 1);
    assert_eq!(object("still")["shown"][20], 0);
    assert!(object("mover")["path"].is_number());
    assert!(object("arm")["bone_paths"][0].is_null() && object("arm")["bone_paths"][1].is_number());
    assert_eq!(object("grower")["shapes"].as_array().unwrap().len(), 16);
    assert_eq!(data.len(), 2 * 31 * 16);
    assert_eq!(shapes.len(), v["meshes"].as_array().unwrap().len());
}

#[test]
fn tracks_leave_with_their_objects_and_survive_a_file() {
    let mut s = Session::default();
    arm(&mut s);
    ok(&mut s, json!([cube("a"), {"cmd": "motion", "ids": ["a"], "motion": "drop"}, {"cmd": "delete_objects", "ids": ["a"]}]));
    assert_eq!(s.doc().timeline.tracks.len(), 1);
    let path = std::env::temp_dir().join(format!("velune-anim-{}.velune", std::process::id()));
    s.call(&Actor::Human, "save", json!({"path": path, "overwrite": true})).unwrap();
    let before = s.doc().clone();
    s.call(&Actor::Human, "open", json!({"path": path})).unwrap();
    assert_eq!(*s.doc(), before);
    assert!(s.call(&Actor::Human, "undo", Value::Null).is_ok(), "history survived");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn locked_objects_cannot_be_animated_by_agents() {
    let mut s = Session::default();
    ok(&mut s, json!([cube("a")]));
    s.call(&Actor::Human, "apply", json!({"commands": [{"cmd": "update_object", "id": "a", "locked": true}]})).unwrap();
    s.call(&bot(), "scene", Value::Null).unwrap();
    assert!(err(&mut s, json!([{"cmd": "motion", "ids": ["a"], "motion": "spin"}])).contains("locked"));
}

#[test]
fn effects_move_change_and_remember_their_way() {
    let mut s = Session::default();
    ok(&mut s, json!([
        {"cmd": "add_object", "id": "torch", "kind": "group"},
        {"cmd": "add_object", "id": "fire", "kind": "effect", "parent": "torch", "position": [0, 0, 1]},
        {"cmd": "add_object", "id": "rain", "kind": "effect", "effect": {"effect": "rain", "size": [4, 4, 3]}},
        {"cmd": "animate", "target": "torch.position.x", "keys": [[0, 0], [2, 4, "linear"]]},
        {"cmd": "animate", "target": "fire.size.z", "keys": [[0, 1], [2, 3, "linear"]]},
        {"cmd": "pose", "t": 1, "commands": [{"cmd": "update_object", "id": "rain", "effect": {"effect": "rain", "amount": 3, "size": [4, 4, 3]}}]}
    ]));
    let v = s.view(None, Some(1.0)).unwrap();
    let (fire, rain) = (&v["effects"][0], &v["effects"][1]);
    assert_eq!((&fire["id"], &fire["size"], &rain["amount"]), (&json!("fire"), &json!([0.6, 0.6, 2.0]), &json!(3.0)));
    // An eighth of a second earlier it was a quarter of a metre behind, and before the start it stood still.
    near(&fire["trail"][1][12], 1.75);
    near(&fire["trail"][39][12], 0.0);
    assert!(rain["trail"].is_null() && v["time"] == 1.0);
    let rest = s.view(None, None).unwrap();
    assert!(rest["time"].is_null() && rest["effects"][0]["trail"].is_null() && rest["effects"][1]["amount"] == 1.0);
    // Playback gets the same.
    let (bytes, _) = velune_core::view::bake(s.evaluator(), s.doc()).unwrap();
    let head: Value = serde_json::from_slice(&bytes[4..4 + u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize]).unwrap();
    assert_eq!(head["effects"][0]["looks"][30]["size"], fire["size"]);
    assert!(head["effects"][0]["path"].is_u64() && head["effects"][1]["path"].is_null());
    for (effect, says) in [(json!({"size": [1, 0, 1]}), "size"), (json!({"amount": 9}), "amount"), (json!({"color": "red"}), "#rrggbb"), (json!({"effect": "ice"}), "ice")] {
        let e = err(&mut s, json!([{"cmd": "add_object", "kind": "effect", "effect": effect}]));
        assert!(e.contains(says), "{e}");
    }
}
