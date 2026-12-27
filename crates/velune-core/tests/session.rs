//! The promises agents and people rely on: atomic, undoable, reproducible, supervised.
use velune_core::session::{Actor, Session};
use serde_json::{Value, json};
use std::path::PathBuf;

fn bot() -> Actor {
    Actor::Agent("bot".into())
}

fn apply(s: &mut Session, who: &Actor, commands: Value) -> anyhow::Result<Value> {
    s.call(who, "apply", json!({"commands": commands}))
}

fn ok(s: &mut Session, who: &Actor, commands: Value) -> Value {
    apply(s, who, commands).unwrap_or_else(|e| panic!("{e:#}"))
}

fn err(s: &mut Session, who: &Actor, commands: Value) -> String {
    format!("{:#}", apply(s, who, commands).expect_err("should have been refused"))
}

fn object(s: &mut Session, id: &str) -> Value {
    s.call(&Actor::Human, "inspect", json!({"object": id})).unwrap()
}

fn cube(id: &str, size: f64) -> Value {
    json!({"cmd": "add_object", "id": id, "nodes": [{"op": "box", "size": [size, size, size]}]})
}

fn file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("velune-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

/// The example every agent reads first has to work exactly as written.
#[test]
fn guide_example_works() {
    let text = velune_core::reference::topic("start").unwrap();
    let from = text.find("{\"label\":\"Table\"").unwrap();
    let to = from + text[from..].find("\n\n").unwrap();
    let call: Value = serde_json::from_str(&text[from..to]).unwrap();
    let mut s = Session::default();
    s.call(&bot(), "apply", call).unwrap_or_else(|e| panic!("{e:#}"));
    assert_eq!(object(&mut s, "top")["max"][2], 0.74);
    let leg = object(&mut s, "leg_3");
    assert_eq!((&leg["min"][2], &leg["max"][2]), (&json!(0.0), &json!(0.7)));
    assert_eq!((&leg["min"][0], &leg["max"][1]), (&json!(-0.725), &json!(-0.275)));
    // Parts stay together when a parameter changes.
    ok(&mut s, &bot(), json!([{"cmd": "set_param", "name": "h", "value": 1.0}]));
    let leg = object(&mut s, "leg_3");
    assert_eq!((&leg["min"][2], &leg["max"][2]), (&json!(0.0), &json!(0.98)));
    ok(&mut s, &bot(), json!([{"cmd": "set_param", "name": "h", "value": 0.72}]));
    let v = s.call(&bot(), "validate", Value::Null).unwrap();
    assert_eq!((&v["errors"], &v["warnings"]), (&json!(0), &json!(0)), "{v}");
    for t in velune_core::reference::TOPICS {
        assert!(velune_core::reference::topic(t).unwrap().len() > 200);
    }
}

#[test]
fn parameters_drive_geometry() {
    let mut s = Session::default();
    ok(&mut s, &bot(), json!([
        {"cmd": "set_param", "name": "w", "value": 2},
        {"cmd": "set_param", "name": "half", "value": "=w/2"},
        {"cmd": "add_object", "id": "b", "position": [0, 0, "=half"], "nodes": [
            {"op": "box", "size": ["=w", 1, 1], "segments": ["=round(w)", 1, 1]}]}
    ]));
    assert_eq!(object(&mut s, "b")["size"], json!([2.0, 1.0, 1.0]));
    ok(&mut s, &bot(), json!([{"cmd": "set_param", "name": "w", "value": 4}]));
    let b = object(&mut s, "b");
    assert_eq!((&b["size"][0], &b["max"][2], &b["faces"]), (&json!(4.0), &json!(2.5), &json!(18)));
    assert!(err(&mut s, &bot(), json!([{"cmd": "delete_param", "name": "w"}])).contains("'w'"));
    assert!(err(&mut s, &bot(), json!([{"cmd": "set_param", "name": "w", "value": "=half"}])).contains("circle"));
}

#[test]
fn a_failing_command_changes_nothing() {
    let mut s = Session::default();
    ok(&mut s, &bot(), json!([cube("a", 1.0)]));
    let before = s.doc().clone();
    let e = err(&mut s, &bot(), json!([cube("b", 1.0), {"cmd": "add_node", "object": "a", "node": {"op": "bevel", "widht": 0.1}}]));
    assert!(e.contains("widht"), "{e}");
    let e = err(&mut s, &bot(), json!([{"cmd": "add_node", "object": "a", "node": {"op": "extrude", "select": {"tag": "nope"}, "distance": 1}}]));
    assert!(e.contains("box1.top"), "the message should list the tags: {e}");
    assert_eq!(*s.doc(), before);
}

#[test]
fn editing_an_early_step_keeps_later_ones() {
    let mut s = Session::default();
    ok(&mut s, &bot(), json!([{"cmd": "add_object", "id": "a", "nodes": [
        {"op": "box", "size": [1, 1, 1]},
        {"op": "inset", "select": {"side": "top"}, "width": 0.2},
        {"op": "extrude", "select": {"tag": "inset1.inner"}, "distance": 0.5}]}]));
    assert_eq!(object(&mut s, "a")["volume"], 1.18);
    ok(&mut s, &bot(), json!([{"cmd": "update_node", "object": "a", "node": "box1", "set": {"size": [2, 2, 1], "segments": [3, 3, 1]}}]));
    assert_eq!(object(&mut s, "a")["max"][2], 1.0);
    ok(&mut s, &bot(), json!([{"cmd": "update_node", "object": "a", "node": "box1", "set": {"segments": null}}]));
    assert_eq!(object(&mut s, "a")["volume"], 5.28);
    ok(&mut s, &bot(), json!([{"cmd": "update_node", "object": "a", "node": "extrude1", "set": {"enabled": false}}]));
    assert_eq!(object(&mut s, "a")["volume"], 4.0);
    ok(&mut s, &bot(), json!([{"cmd": "remove_node", "object": "a", "node": "inset1"}, {"cmd": "remove_node", "object": "a", "node": "extrude1"}]));
    assert_eq!(object(&mut s, "a")["faces"], 6);
}

#[test]
fn live_cutters_and_linked_copies() {
    let mut s = Session::default();
    ok(&mut s, &bot(), json!([cube("block", 2.0),
        {"cmd": "add_object", "id": "cutter", "position": [0.5, 0, 0], "nodes": [{"op": "box", "size": [1, 1, 4]}]},
        {"cmd": "add_node", "object": "block", "node": {"id": "cut", "op": "object", "object": "cutter"}},
        {"cmd": "add_node", "object": "block", "node": {"op": "boolean", "mode": "difference", "inputs": ["box1", "cut"]}},
        {"cmd": "update_object", "id": "block", "output": "boolean1"},
        {"cmd": "update_object", "id": "cutter", "visible": false}]));
    assert_eq!(object(&mut s, "block")["volume"], 6.0);
    ok(&mut s, &bot(), json!([{"cmd": "update_object", "id": "cutter", "position": [1.0, 0, 0]}]));
    assert_eq!(object(&mut s, "block")["volume"], 7.0);
    assert!(err(&mut s, &bot(), json!([{"cmd": "delete_objects", "ids": ["cutter"]}])).contains("block"));
    let e = err(&mut s, &bot(), json!([{"cmd": "add_node", "object": "cutter", "node": {"id": "x", "op": "object", "object": "block"}},
        {"cmd": "update_object", "id": "cutter", "output": "x"}]));
    assert!(e.contains("circular"), "{e}");
    ok(&mut s, &bot(), json!([{"cmd": "duplicate", "id": "block", "new_id": "copy", "linked": true, "offset": [5, 0, 0], "count": 2}]));
    assert_eq!(object(&mut s, "copy_2")["min"][0], 9.0);
    ok(&mut s, &bot(), json!([{"cmd": "update_node", "object": "block", "node": "box1", "set": {"size": [2, 2, 1]}}]));
    assert_eq!(object(&mut s, "copy")["volume"], 3.5);
}

#[test]
fn hierarchy_and_placement() {
    let mut s = Session::default();
    ok(&mut s, &bot(), json!([
        {"cmd": "add_object", "id": "g", "kind": "group", "position": [10, 0, 0], "rotation": [0, 0, 90]},
        {"cmd": "add_object", "id": "a", "parent": "g", "position": [1, 0, 0], "nodes": [{"op": "box", "size": [1, 1, 1]}]},
        cube("b", 2.0),
        {"cmd": "place", "id": "a", "at": "bottom", "to": {"object": "b", "at": "top-right"}}]));
    let a = object(&mut s, "a");
    assert_eq!((&a["min"], &a["max"]), (&json!([0.5, -0.5, 1.0]), &json!([1.5, 0.5, 2.0])));
    // Leaving the group must not move the object.
    ok(&mut s, &bot(), json!([{"cmd": "update_object", "id": "a", "parent": ""}]));
    assert_eq!(object(&mut s, "a")["min"], a["min"]);
    assert!(err(&mut s, &bot(), json!([{"cmd": "update_object", "id": "g", "parent": "g"}])).contains("itself"));
    ok(&mut s, &bot(), json!([{"cmd": "add_object", "id": "cam", "kind": "camera", "position": [0, -5, 0], "look_at": [0, 0, 0]}]));
    assert_eq!(object(&mut s, "cam")["transform"]["rotation"], json!([90.0, 0.0, 0.0]));
}

#[test]
fn relative_transforms() {
    let mut s = Session::default();
    ok(&mut s, &bot(), json!([cube("a", 1.0),
        {"cmd": "add_object", "id": "c", "parent": "a", "position": [2, 0, 0], "nodes": [{"op": "box", "size": [1, 1, 1]}]},
        {"cmd": "transform_objects", "ids": ["a", "c"], "translate": [1, 0, 0], "angle": 90, "scale": [2, 2, 2]}]));
    assert_eq!(object(&mut s, "c")["min"], json!([0.0, 3.0, -1.0]));
    ok(&mut s, &bot(), json!([{"cmd": "transform_objects", "ids": ["a"], "angle": 180, "pivot": [0, 0, 0]}]));
    assert_eq!(object(&mut s, "a")["max"], json!([0.0, 1.0, 1.0]));
}

#[test]
fn attachments_follow_move_and_let_go() {
    let mut s = Session::default();
    ok(&mut s, &bot(), json!([cube("base", 1.0), cube("lid", 0.5),
        {"cmd": "place", "id": "lid", "at": "bottom", "to": {"object": "base", "at": "top"}}]));
    let bottom = |s: &mut Session| object(s, "lid")["min"].clone();
    assert_eq!(bottom(&mut s), json!([-0.25, -0.25, 0.5]));
    let size = |z: f64| json!([{"cmd": "update_node", "object": "base", "node": "box1", "set": {"size": [1, 1, z]}}]);
    ok(&mut s, &bot(), size(3.0));
    assert_eq!(bottom(&mut s)[2], 1.5);
    ok(&mut s, &bot(), json!([{"cmd": "transform_objects", "ids": ["lid"], "translate": [0.1, 0, 1], "angle": 90}]));
    assert_eq!(bottom(&mut s), json!([-0.15, -0.25, 2.5]));
    ok(&mut s, &bot(), size(1.0));
    assert_eq!(bottom(&mut s)[2], 1.5, "the offset is kept");
    let e = err(&mut s, &bot(), json!([{"cmd": "place", "id": "base", "to": {"object": "lid"}}]));
    assert!(e.contains("circular"), "{e}");
    ok(&mut s, &bot(), json!([{"cmd": "delete_objects", "ids": ["base"]}]));
    assert_eq!(bottom(&mut s), json!([-0.15, -0.25, 1.5]), "it stays when its base goes");
    assert!(object(&mut s, "lid")["attached"].is_null());
}

#[test]
fn loops_make_complex_things_short() {
    let mut s = Session::default();
    s.call(&Actor::Human, "policy", json!({"mode": "auto", "ask": ["delete"]})).unwrap();
    ok(&mut s, &bot(), json!([
        {"cmd": "set_param", "name": "teeth", "value": 12},
        {"cmd": "add_object", "id": "gear", "nodes": [{"op": "extrude_profile", "height": 0.2, "points": [
            {"for": "i", "count": "=teeth*4", "value": ["=(1+0.2*(floor(i/2)%2))*cos(i*90/teeth)", "=(1+0.2*(floor(i/2)%2))*sin(i*90/teeth)"]}]}]},
        {"cmd": "repeat", "for": "i", "count": 3, "commands": [{"cmd": "repeat", "for": "j", "count": 2, "commands": [
            {"cmd": "add_object", "id": "p{i}_{j+1}", "name": "Post {i+1}", "position": ["=i*2", "=j-teeth", 0], "nodes": [{"op": "box", "size": ["=0.1+i*0.1", 1, 1]}]}]}]}]));
    assert_eq!(object(&mut s, "gear")["faces"], 50);
    let p = object(&mut s, "p2_2");
    assert_eq!((&p["name"], &p["size"][0], &p["min"][1]), (&json!("Post 3"), &json!(0.3), &json!(-11.5)));
    ok(&mut s, &bot(), json!([{"cmd": "set_param", "name": "teeth", "value": 20}]));
    assert_eq!(object(&mut s, "gear")["faces"], 82, "loops stay live");
    let p = ok(&mut s, &bot(), json!([{"cmd": "repeat", "for": "i", "count": 1, "commands": [{"cmd": "delete_objects", "ids": ["gear"]}]}]));
    assert_eq!(p["status"], "awaiting_approval", "a loop must not hide a deletion");
    assert!(err(&mut s, &bot(), json!([{"cmd": "repeat", "for": "i", "count": 9999, "commands": []}])).contains("2000"));
}

#[test]
fn presets_and_pictures() {
    let mut s = Session::default();
    ok(&mut s, &bot(), json!([
        {"cmd": "add_object", "id": "a", "material": "oak", "nodes": [{"op": "box", "size": [1, 1, 1]}, {"op": "paint", "select": {"side": "top"}, "material": "gold"}]},
        {"cmd": "set_environment", "set": {"preset": "sunset", "fog": 0}}]));
    assert_eq!((s.doc().materials["gold"].metallic, s.doc().environment.fog), (1.0, 0.0));
    let e = err(&mut s, &bot(), json!([{"cmd": "set_material", "id": "x", "set": {"preset": "okk"}}]));
    assert!(e.contains("walnut"), "{e}");
    assert!(err(&mut s, &bot(), json!([{"cmd": "set_material", "id": "x", "set": {"texture": "wod"}}])).contains("wood"));
    for (table, cmd) in [(velune_core::look::MATERIALS, "set_material"), (velune_core::look::ENVIRONMENTS, "set_environment")] {
        for (name, _) in table {
            let mut c = json!({"cmd": cmd, "set": {"preset": name}});
            if cmd == "set_material" {
                c["id"] = json!(name);
            }
            ok(&mut s, &bot(), json!([c]));
        }
    }
    let pic = file("pic.png");
    std::fs::write(&pic, velune_core::io::image::png(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255]).unwrap()).unwrap();
    ok(&mut s, &bot(), json!([{"cmd": "set_material", "id": "poster", "set": {"image": pic}}, {"cmd": "update_object", "id": "a", "material": "poster"}]));
    std::fs::remove_file(&pic).unwrap();
    let path = file("pic.velune");
    s.call(&Actor::Human, "save", json!({"path": path, "overwrite": true})).unwrap();
    let mut t = Session::default();
    t.call(&Actor::Human, "open", json!({"path": path})).unwrap();
    assert_eq!(t.doc(), s.doc());
    let id = t.doc().materials["poster"].texture.clone().unwrap();
    assert!(t.pass().unwrap().image(id.strip_prefix("image:").unwrap()).is_some(), "the picture travels with the project");
    t.call(&Actor::Human, "undo", Value::Null).unwrap();
    assert!(!t.doc().materials.contains_key("poster"));
    let glb = file("pic.glb");
    s.call(&Actor::Human, "export", json!({"path": glb, "overwrite": true})).unwrap();
    let mut u = Session::default();
    let r = u.call(&Actor::Human, "import", json!({"path": glb})).unwrap();
    assert!(r["notes"][0].as_str().unwrap().contains("textures"));
}

#[test]
fn undo_redo_rollback_and_gestures() {
    let me = Actor::Human;
    let mut s = Session::default();
    let first = ok(&mut s, &me, json!([cube("a", 1.0)]))["transaction"].clone();
    for z in 1..=5 {
        s.call(&me, "apply", json!({"gesture": "drag", "commands": [{"cmd": "update_object", "id": "a", "position": [0, 0, z]}]})).unwrap();
    }
    let after = s.doc().clone();
    assert_eq!(s.call(&me, "history", Value::Null).unwrap()["done"].as_array().unwrap().len(), 2, "a drag is one step");
    s.call(&me, "undo", Value::Null).unwrap();
    assert_eq!(object(&mut s, "a")["max"][2], 0.5);
    s.call(&me, "redo", Value::Null).unwrap();
    assert_eq!(*s.doc(), after);
    ok(&mut s, &me, json!([{"cmd": "delete_objects", "ids": ["a"]}]));
    s.call(&me, "rollback", json!({"to": first})).unwrap();
    assert_eq!(object(&mut s, "a")["max"][2], 0.5);
}

#[test]
fn people_stay_in_charge() {
    let me = Actor::Human;
    let mut s = Session::default();
    ok(&mut s, &bot(), json!([cube("a", 1.0), cube("b", 1.0)]));
    // A person steps in: the agent must look again before touching that object, but may go on elsewhere.
    ok(&mut s, &me, json!([{"cmd": "update_object", "id": "a", "position": [3, 0, 0]}]));
    let grow = |id: &str| json!([{"cmd": "update_node", "object": id, "node": "box1", "set": {"size": [2, 2, 2]}}]);
    assert!(err(&mut s, &bot(), grow("a")).contains("changed by a person"));
    ok(&mut s, &bot(), grow("b"));
    assert!(err(&mut s, &bot(), grow("a")).contains("changed by a person"), "its own edit must not hide the news");
    let seen = s.call(&bot(), "scene", Value::Null).unwrap();
    assert_eq!(seen["changed_since_you_looked"], json!(["object:a by a person"]));
    ok(&mut s, &bot(), grow("a"));
    // Agents undo their own work only.
    ok(&mut s, &me, json!([{"cmd": "update_object", "id": "a", "locked": true}]));
    s.call(&bot(), "scene", Value::Null).unwrap();
    assert!(format!("{:#}", s.call(&bot(), "undo", Value::Null).unwrap_err()).contains("own work"));
    assert!(format!("{:#}", s.call(&bot(), "rollback", json!({"to": 0})).unwrap_err()).contains("own work"));
    assert!(err(&mut s, &bot(), json!([{"cmd": "delete_objects", "ids": ["a"]}])).contains("locked"));
    assert!(err(&mut s, &bot(), json!([{"cmd": "update_object", "id": "a", "locked": false}])).contains("locked"));
    for m in ["policy", "approve", "reject", "document"] {
        assert!(s.call(&bot(), m, json!({"mode": "auto"})).is_err());
    }
    s.call(&me, "policy", json!({"mode": "read_only"})).unwrap();
    assert!(err(&mut s, &bot(), grow("b")).contains("paused"));
    s.call(&bot(), "inspect", json!({"object": "a"})).unwrap();
}

#[test]
fn approval_flow() {
    let me = Actor::Human;
    let mut s = Session::default();
    ok(&mut s, &bot(), json!([cube("a", 1.0), cube("b", 1.0)]));
    s.call(&me, "policy", json!({"mode": "auto", "ask": ["delete"]})).unwrap();
    let p = ok(&mut s, &bot(), json!([{"cmd": "delete_objects", "ids": ["a"]}]));
    assert_eq!(p["status"], "awaiting_approval");
    assert!(s.doc().objects.contains_key("a"));
    s.call(&me, "reject", json!({"id": p["proposal"], "reason": "keep it"})).unwrap();
    assert_eq!(s.call(&bot(), "proposal", json!({"id": p["proposal"]})).unwrap()["result"]["reason"], "keep it");
    s.call(&me, "policy", json!({"mode": "approve"})).unwrap();
    let p = ok(&mut s, &bot(), json!([{"cmd": "update_node", "object": "a", "node": "box1", "set": {"size": [3, 3, 3]}}]));
    assert_eq!(p["would_change"][0]["volume"], 27.0);
    let preview = s.call(&me, "view", json!({"proposal": p["proposal"]})).unwrap();
    assert_eq!((&preview["objects"][0]["ghost"], &preview["objects"][1]["ghost"]), (&json!(true), &json!(false)));
    // The person's edit in the meantime survives the approval.
    ok(&mut s, &me, json!([{"cmd": "update_object", "id": "a", "name": "Mine"}]));
    assert_eq!(s.call(&me, "approve", json!({"id": p["proposal"]})).unwrap()["status"], "approved");
    let a = object(&mut s, "a");
    assert_eq!((&a["name"], &a["volume"]), (&json!("Mine"), &json!(27.0)));
    assert!(s.call(&me, "approve", json!({"id": p["proposal"]})).is_err(), "only once");
}

#[test]
fn validation_finds_real_problems() {
    let mut s = Session::default();
    ok(&mut s, &bot(), json!([
        {"cmd": "add_object", "id": "floor", "position": [0, 0, -0.05], "nodes": [{"op": "box", "size": [5, 5, 0.1]}]},
        {"cmd": "add_object", "id": "lamp", "position": [0, 0, 2], "nodes": [{"op": "sphere", "radius": 0.5}]},
        {"cmd": "add_object", "id": "sheet", "position": [2, 0, 0], "nodes": [{"op": "plane", "size": [1, 1]}]},
        {"cmd": "add_object", "id": "crossed", "position": [-2, 0, 0.5], "nodes": [
            {"id": "p", "op": "box", "size": [1, 1, 1]}, {"id": "q", "op": "box", "size": [0.5, 0.5, 2]},
            {"op": "join", "inputs": ["p", "q"]}]}]));
    let missed = ok(&mut s, &bot(), json!([{"cmd": "add_object", "id": "miss", "position": [0, 2, 0.5], "nodes": [
        {"id": "p", "op": "box", "size": [1, 1, 1]}, {"id": "q", "op": "transform", "translate": [3, 0, 0], "inputs": ["r"]}, {"id": "r", "op": "box", "size": [1, 1, 1]},
        {"op": "boolean", "mode": "difference", "inputs": ["p", "q"]}]}]));
    assert_eq!(missed["objects"][0]["problems"][0]["code"], "missed_cut");
    let v = s.call(&bot(), "validate", Value::Null).unwrap();
    let codes: Vec<_> = v["issues"].as_array().unwrap().iter().map(|i| format!("{}:{}", i["object"].as_str().unwrap(), i["code"].as_str().unwrap())).collect();
    for want in ["lamp:floating", "sheet:open_edges", "crossed:self_intersection"] {
        assert!(codes.iter().any(|c| c == want), "missing {want} in {codes:?}");
    }
    assert!(!codes.iter().any(|c| c.starts_with("floor")), "{codes:?}");
    let m = s.call(&bot(), "measure", json!({"from": {"object": "lamp", "at": "bottom"}, "to": {"object": "floor", "at": "top"}})).unwrap();
    assert_eq!((&m["distance"], &m["surface_gap"]), (&json!(1.5), &json!(1.5)));
}

#[test]
fn projects_reopen_with_their_history() {
    let path = file("p.velune");
    let me = Actor::Human;
    let mut s = Session::default();
    ok(&mut s, &bot(), json!([cube("a", 1.0), {"cmd": "set_material", "id": "red", "set": {"color": "#cc2200"}}]));
    ok(&mut s, &me, json!([{"cmd": "update_object", "id": "a", "material": "red"}]));
    ok(&mut s, &bot(), json!([cube("c", 1.0), {"cmd": "bake", "object": "c"}]));
    assert!(s.dirty());
    s.call(&me, "save", json!({"path": path, "overwrite": true})).unwrap();
    assert!(!s.dirty());
    let mut t = Session::default();
    t.call(&me, "open", json!({"path": path})).unwrap();
    assert_eq!(t.doc(), s.doc());
    assert_eq!(object(&mut t, "c")["volume"], 1.0);
    for _ in 0..3 {
        t.call(&me, "undo", Value::Null).unwrap();
    }
    assert!(t.doc().objects.is_empty());
    for _ in 0..3 {
        t.call(&me, "redo", Value::Null).unwrap();
    }
    assert_eq!(t.doc(), s.doc());
    // A second generation, whose history starts from a recovered document, must reopen too.
    ok(&mut t, &me, json!([cube("d", 1.0)]));
    t.call(&me, "save", Value::Null).unwrap();
    s.call(&me, "open", json!({"path": path})).unwrap();
    assert_eq!(s.doc(), t.doc());
    std::fs::write(&path, "{\"velune\":99}").unwrap();
    assert!(format!("{:#}", s.call(&me, "open", json!({"path": path})).unwrap_err()).contains("newer"));
    assert_eq!(s.doc(), t.doc(), "a failed open keeps the current project");
}

#[test]
fn exchange_formats_round_trip() {
    let me = Actor::Human;
    let mut s = Session::default();
    ok(&mut s, &me, json!([
        {"cmd": "set_material", "id": "red", "set": {"color": "#cc2200", "metallic": 1, "roughness": 0.25}},
        {"cmd": "add_object", "id": "g", "kind": "group", "position": [1, 2, 3], "rotation": [0, 0, 30]},
        {"cmd": "add_object", "id": "a", "parent": "g", "rotation": [20, 0, 0], "material": "red", "nodes": [
            {"op": "box", "size": [1, 2, 3]}, {"op": "bevel", "width": 0.1, "segments": 2}]},
        {"cmd": "add_object", "id": "sun", "kind": "light", "position": [0, 0, 5], "look_at": [1, 0, 0]}]));
    let want = object(&mut s, "a");
    for (ext, closed) in [("glb", true), ("obj", true), ("stl", true)] {
        let path = file(&format!("x.{ext}"));
        s.call(&me, "export", json!({"path": path, "overwrite": true})).unwrap();
        assert!(s.call(&me, "export", json!({"path": path})).is_err(), "never overwrite silently");
        let mut t = Session::default();
        t.call(&me, "import", json!({"path": path, "name": "in"})).unwrap();
        let v = t.call(&me, "scene", Value::Null).unwrap();
        let mesh = v["objects"].as_array().unwrap().iter().find(|o| o["kind"] == "mesh").unwrap().clone();
        for k in ["min", "max"] {
            for i in 0..3 {
                let (a, b) = (mesh[k][i].as_f64().unwrap(), want[k][i].as_f64().unwrap());
                assert!((a - b).abs() < 1e-3, "{ext} {k}[{i}]: {a} != {b}");
            }
        }
        assert_eq!(mesh["closed"].is_null(), closed, "{ext} must come back as a solid");
        let (a, b) = (mesh["volume"].as_f64().unwrap(), want["volume"].as_f64().unwrap());
        assert!((a - b).abs() < 1e-3, "{ext} volume {a} != {b}");
        if ext != "stl" {
            let m = v["materials"].as_object().unwrap().values().find(|m| m["metallic"] == 1.0).unwrap();
            assert_eq!(m["color"], "#cc2200");
        }
        if ext == "obj" {
            assert_eq!(mesh["faces"], want["faces"], "OBJ keeps polygons");
        }
    }
}

#[test]
fn replaying_commands_gives_the_same_geometry() {
    let commands = json!([
        {"cmd": "add_object", "id": "rock", "nodes": [{"op": "sphere", "radius": 1}, {"op": "displace", "strength": 0.2, "feature": 0.7, "seed": 4}]},
        {"cmd": "add_object", "id": "part", "nodes": [
            {"id": "a", "op": "box", "size": [1, 1, 1]}, {"id": "b", "op": "cylinder", "radius": 0.3, "height": 2},
            {"op": "boolean", "mode": "difference", "inputs": ["a", "b"]}, {"op": "bevel", "select": {"tag": "boolean1.cut", "rim": true}, "width": 0.02}]}]);
    let run = || {
        let mut s = Session::default();
        ok(&mut s, &bot(), commands.clone());
        let view = s.view(None, None).unwrap();
        let mesh = |i: usize| s.mesh(view["objects"][i]["mesh"].as_str().unwrap()).unwrap().bytes();
        (mesh(0), mesh(1))
    };
    assert!(run() == run());
}

/// Projects from when the program was called FORMA have to stay readable.
#[test]
fn opens_projects_with_the_old_name() {
    let mut s = Session::default();
    s.call(&Actor::Human, "apply", json!({"commands": [{"cmd": "add_object", "id": "a", "nodes": [{"op": "box", "size": [1, 1, 1]}]}]})).unwrap();
    let dir = std::env::temp_dir().join(format!("velune-old-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (new, old) = (dir.join("a.velune"), dir.join("a.forma"));
    s.call(&Actor::Human, "save", json!({"path": new})).unwrap();
    let text = std::fs::read_to_string(&new).unwrap();
    assert!(text.starts_with("{\"velune\":1,"));
    std::fs::write(&old, text.replacen("velune", "forma", 1)).unwrap();
    let mut t = Session::default();
    t.call(&Actor::Human, "open", json!({"path": old})).unwrap();
    assert_eq!(t.doc().objects.len(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The UI keeps what it knows and only gets what changed.
#[test]
fn document_sends_only_changes() {
    let mut s = Session::default();
    let me = Actor::Human;
    let add = |id: &str| json!({"commands": [{"cmd": "add_object", "id": id, "nodes": [{"op": "box", "size": [1, 1, 1]}]}]});
    s.call(&me, "apply", add("a")).unwrap();
    s.call(&me, "apply", add("b")).unwrap();
    let all = s.call(&me, "document", Value::Null).unwrap();
    assert!(all["gone"].is_null() && all["document"]["objects"].as_object().unwrap().len() == 2);
    s.call(&me, "apply", json!({"commands": [{"cmd": "delete_objects", "ids": ["a"]}, {"cmd": "update_object", "id": "b", "name": "B"}]})).unwrap();
    s.call(&me, "apply", add("c")).unwrap();
    let new = s.call(&me, "document", json!({"since": all["rev"]})).unwrap();
    assert_eq!((&new["gone"], new["document"]["objects"].as_object().unwrap().keys().cloned().collect::<Vec<_>>()), (&json!(["a"]), vec!["b".to_string(), "c".into()]));
    // Somebody who knows something else gets everything.
    assert!(s.call(&me, "document", json!({"since": 1})).unwrap()["gone"].is_null());
}
