//! How long physics takes: cargo run --release -p velune-core --example physics
use serde_json::{Value, json};
use std::time::Instant;
use velune_core::session::{Actor, Session};
use velune_core::{anim, view};

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let floor = json!({"cmd": "add_object", "id": "floor", "nodes": [{"op": "box", "size": [6, 6, 0.1]}], "position": [0, 0, -0.05]});
    let tub = json!({"cmd": "add_object", "id": "tub", "nodes": [{"id": "a", "op": "box", "size": [1.2, 0.7, 0.5]}, {"id": "b", "op": "box", "size": [1.1, 0.6, 0.5]},
        {"op": "transform", "id": "c", "inputs": ["b"], "translate": [0, 0, 0.05]}, {"op": "boolean", "mode": "difference", "inputs": ["a", "c"]}], "position": [0, 0, 0.25]});
    let vase = json!({"op": "revolve", "points": [[0, 0], [0.05, 0], [0.08, 0.1], [0.05, 0.18], [0.045, 0.18], [0.074, 0.1], [0.045, 0.008], [0, 0.008]], "segments": 48});
    let many = |n: u32, op: Value| json!([floor, {"cmd": "repeat", "for": "i", "count": n, "commands": [
        {"cmd": "add_object", "id": "b{i}", "nodes": [op], "rotation": ["=i*40", "=i*25", 0], "position": ["=0.3*sin(i*77)", "=0.3*cos(i*50)", "=0.4+i*0.08"]},
        {"cmd": "physics", "ids": ["b{i}"], "set": {"body": "solid"}}]}]);
    let cases = [
        ("300 boxes", many(300, json!({"op": "box", "size": [0.12, 0.12, 0.12]}))),
        ("40 rings", many(40, json!({"op": "torus", "radius": 0.1, "tube": 0.035}))),
        ("tablecloth", json!([floor, {"cmd": "add_object", "id": "table", "nodes": [{"op": "cylinder", "radius": 0.5, "height": 0.05, "segments": 64}], "position": [0, 0, 0.7]},
            {"cmd": "add_object", "id": "sheet", "nodes": [{"op": "plane", "size": [1.7, 1.7]}], "position": [0, 0, 1.1]}, {"cmd": "physics", "ids": ["sheet"], "set": {"body": "cloth"}}])),
        ("water in a tub", json!([floor, tub, {"cmd": "add_object", "id": "water", "nodes": [{"op": "box", "size": [0.35, 0.55, 0.42]}], "position": [-0.35, 0, 0.28]},
            {"cmd": "physics", "ids": ["water"], "set": {"body": "liquid"}}])),
        ("honey", json!([floor, {"cmd": "add_object", "id": "bread", "nodes": [{"op": "cylinder", "radius": 0.08, "height": 0.05}], "position": [0, 0, 0.025]},
            {"cmd": "add_object", "id": "honey", "nodes": [{"op": "cylinder", "radius": 0.02, "height": 0.16}], "position": [0, 0, 0.2]},
            {"cmd": "physics", "ids": ["honey"], "set": {"body": "liquid", "viscosity": 0.6}}])),
        ("chair", json!([floor, {"cmd": "add_piece", "piece": "chair", "position": [0, 0, 0.6]}, {"cmd": "add_piece", "piece": "mug", "position": [1, 0, 0.6]}, {"cmd": "physics", "ids": ["chair", "mug"], "set": {"body": "solid"}}])),
        ("20 vases break", json!([floor, {"cmd": "repeat", "for": "i", "count": 20, "commands": [
            {"cmd": "add_object", "id": "v{i}", "nodes": [vase], "position": ["=(i%5)*0.4-0.8", "=floor(i/5)*0.4-0.8", "=0.8+i*0.05"]},
            {"cmd": "physics", "ids": ["v{i}"], "set": {"body": "solid", "density": 2.4, "breaks": 0.3}}]}])),
        ("vase with water", json!([floor, {"cmd": "add_object", "id": "vase", "nodes": [vase], "position": [0, 0, 1]},
            {"cmd": "add_object", "id": "water", "nodes": [{"op": "cylinder", "radius": 0.045, "height": 0.1}], "position": [0, 0, 1.065]},
            {"cmd": "physics", "ids": ["vase"], "set": {"body": "solid", "density": 2.4, "breaks": 0.3}},
            {"cmd": "physics", "ids": ["water"], "set": {"body": "liquid"}}])),
        ("tap into a tub", json!([floor, tub, {"cmd": "add_object", "id": "tap", "nodes": [{"op": "cylinder", "radius": 0.03, "height": 0.02}], "position": [0, 0, 1]},
            {"cmd": "physics", "ids": ["tap"], "set": {"body": "liquid", "pour": 5, "velocity": [0, 0, -1.5]}}])),
        ("water on a sheet", json!([floor, {"cmd": "add_object", "id": "sheet", "nodes": [{"op": "plane", "size": [1.2, 1.2]}], "position": [0, 0, 1]},
            {"cmd": "add_object", "id": "water", "nodes": [{"op": "cylinder", "radius": 0.15, "height": 0.2}], "position": [0, 0, 1.3]},
            {"cmd": "physics", "ids": ["sheet"], "set": {"body": "cloth", "pin": "corners"}}, {"cmd": "physics", "ids": ["water"], "set": {"body": "liquid"}}])),
    ];
    let only = std::env::args().nth(1).unwrap_or_default();
    for (name, commands) in cases.into_iter().filter(|c| c.0.contains(&only)) {
        let mut s = Session::default();
        s.call(&Actor::Human, "apply", json!({"commands": commands})).unwrap();
        let t = Instant::now();
        anim::at(s.doc(), s.evaluator(), 0.0).unwrap();
        let run = t.elapsed();
        let t = Instant::now();
        let (bytes, shapes) = view::bake(s.evaluator(), s.doc()).unwrap();
        let baked = t.elapsed();
        let sent: usize = bytes.len() + shapes.values().map(|s| s.bytes().len()).sum::<usize>();
        println!("{name:16} 5 s worked out in {:5.2} s, made ready to play in {:5.2} s, {:6.1} MB", run.as_secs_f64(), baked.as_secs_f64(), sent as f64 / 1e6);
    }
}
