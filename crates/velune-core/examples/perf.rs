//! Times of everything people and agents wait for. `cargo run --release -p velune-core --example perf [part of a name]`
use velune_core::session::{Actor, Session, rehearse};
use velune_core::{geom, inspect, op::BoolMode, view};

#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;
use serde_json::{Value, json};
use std::time::Instant;

fn best(times: usize, mut f: impl FnMut()) -> f64 {
    (0..times).map(|_| { let t = Instant::now(); f(); t.elapsed().as_secs_f64() * 1000.0 }).fold(f64::MAX, f64::min)
}

/// The way the app runs a call: heavy geometry first, outside of the lock.
fn call(s: &mut Session, who: &Actor, method: &str, params: Value) -> Value {
    if let Some(p) = s.plan(method, &params) {
        rehearse(p, who);
    }
    s.call(who, method, params).unwrap_or_else(|e| panic!("{method}: {e:#}"))
}

fn main() {
    let only = std::env::args().nth(1).unwrap_or_default();
    let row = |name: &str, ms: f64, note: String| println!("{name:<34} {ms:>9.2} ms  {note}");
    let bot = Actor::Agent("bot".into());
    let human = Actor::Human;

    // ---- one recipe, from nothing ----
    let dense = json!({"op": "sphere", "radius": 1, "segments": 512, "rings": 256}); // 131k faces
    let mid = json!({"op": "sphere", "radius": 1, "segments": 200, "rings": 100}); // 20k faces
    let cage = json!({"op": "box", "size": [1, 1, 1], "segments": [20, 20, 20]});
    let recipes = json!({
        "sphere 131k": [dense],
        "subdivide 154k": [cage, {"op": "subdivide", "levels": 3}],
        "bevel 2.4k edges": [cage, {"op": "bevel", "select": {"sharper_than": 30}, "width": 0.01, "segments": 3}],
        "bevel all of 7k edges": [{"op": "box", "size": [1, 1, 1], "segments": [24, 24, 24]}, {"op": "bevel", "width": 0.002}],
        "boolean 20k - 20k": [{"id": "a", "op": "sphere", "radius": 1, "segments": 200, "rings": 100}, {"id": "b", "op": "sphere", "radius": 0.8, "segments": 200, "rings": 100},
            {"id": "c", "op": "transform", "translate": [0.7, 0.1, 0.3], "inputs": ["b"]}, {"op": "boolean", "mode": "difference", "inputs": ["a", "c"]}],
        "ball - ball 131k": [{"id": "a", "op": "sphere", "radius": 1, "segments": 512, "rings": 256}, {"id": "b", "op": "sphere", "radius": 0.8, "segments": 512, "rings": 256},
            {"id": "c", "op": "transform", "translate": [0.7, 0.1, 0.3], "inputs": ["b"]}, {"op": "boolean", "mode": "difference", "inputs": ["a", "c"]}],
        "lined up balls 131k": [{"id": "a", "op": "sphere", "radius": 1, "segments": 512, "rings": 256}, {"id": "b", "op": "sphere", "radius": 0.8, "segments": 512, "rings": 256},
            {"id": "c", "op": "transform", "translate": [0.7, 0, 0], "inputs": ["b"]}, {"op": "boolean", "mode": "difference", "inputs": ["a", "c"]}],
        "ball - ball 4.6k": [{"id": "a", "op": "sphere", "radius": 1, "segments": 96, "rings": 48}, {"id": "b", "op": "sphere", "radius": 0.8, "segments": 96, "rings": 48},
            {"id": "c", "op": "transform", "translate": [0.7, 0.1, 0.3], "inputs": ["b"]}, {"op": "boolean", "mode": "difference", "inputs": ["a", "c"]}],
        "boolean 100 holes": [{"id": "plate", "op": "box", "size": [10, 10, 0.2]}, {"id": "hole", "op": "cylinder", "radius": 0.3, "height": 1}, {"op": "array", "id": "row", "count": 10, "offset": [0.9, 0, 0], "inputs": ["hole"]},
            {"op": "array", "id": "grid", "count": 10, "offset": [0, 0.9, 0], "inputs": ["row"]}, {"op": "transform", "id": "at", "translate": [-4.05, -4.05, 0], "inputs": ["grid"]}, {"op": "boolean", "mode": "difference", "inputs": ["plate", "at"]}],
        "blob 8 shapes": [{"op": "blob", "blend": 0.2, "resolution": 128, "shapes": (0..8).map(|i| json!({"shape": "ellipsoid", "center": [i as f64 * 0.3, 0, (i % 3) as f64 * 0.3], "radii": [0.4, 0.3, 0.35]})).collect::<Vec<_>>()}],
        "remesh 20k": [mid, {"op": "remesh", "size": 0.03}],
        "smooth 131k x10": [dense, {"op": "smooth", "iterations": 10}],
        "displace 131k": [dense, {"op": "displace", "strength": 0.1, "feature": 0.3}],
        "sculpt 131k x50": [dense, {"op": "sculpt", "strokes": (0..50).map(|i| json!({"brush": "inflate", "center": [(i as f64 * 0.4).cos(), (i as f64 * 0.4).sin(), 0.0], "radius": 0.2, "strength": 0.02})).collect::<Vec<_>>()}],
        // The two public cases of Sculta's bench/csg folder.
        "plate100": [{"id": "plate", "op": "box", "size": [10, 10, 0.5]}, {"id": "hole", "op": "cylinder", "radius": 0.15, "height": 1}, {"op": "array", "id": "row", "count": 10, "offset": [1, 0, 0], "inputs": ["hole"]},
            {"op": "array", "id": "grid", "count": 10, "offset": [0, 1, 0], "inputs": ["row"]}, {"op": "transform", "id": "at", "translate": [-4.5, -4.5, 0], "inputs": ["grid"]}, {"op": "boolean", "mode": "difference", "inputs": ["plate", "at"]}],
        "seq30 holes": std::iter::once(json!({"id": "p0", "op": "box", "size": [10, 6, 0.5]})).chain((0..30).flat_map(|i| [
            json!({"id": format!("h{i}"), "op": "cylinder", "radius": 0.12, "height": 1}),
            json!({"id": format!("m{i}"), "op": "transform", "translate": [-4.5 + 0.3 * i as f64, if i % 2 == 0 { 1.2 } else { -1.2 }, 0.0], "inputs": [format!("h{i}")]}),
            json!({"id": format!("p{}", i + 1), "op": "boolean", "mode": "difference", "inputs": [format!("p{i}"), format!("m{i}")]})])).collect::<Vec<_>>(),
        "simplify 131k": [dense, {"op": "simplify", "tolerance": 0.005}],
        "array 200 x 400": [{"op": "sphere", "radius": 0.2, "segments": 20, "rings": 20}, {"op": "array", "count": 200, "offset": [0.5, 0, 0]}],
        "scatter 2000": [{"id": "g", "op": "plane", "size": [20, 20], "segments": [40, 40]}, {"id": "t", "op": "sphere", "radius": 0.1, "segments": 10, "rings": 8}, {"op": "scatter", "count": 2000, "inputs": ["g", "t"]}],
        "terrain 256": [{"op": "terrain", "size": [50, 50], "height": 5, "feature": 12, "segments": 256}],
        "text": [{"op": "text", "text": "Velune is fast", "size": 1}, {"op": "bevel", "select": {"tag": "text1.front"}, "width": 0.01}],
        "extrude, inset, paint 20k": [mid, {"op": "extrude", "select": {"normal": [0, 0, 1], "angle": 40}, "distance": 0.1}, {"op": "inset", "select": {"side": "top"}, "width": 0.001}, {"op": "paint", "select": {"side": "top"}, "material": "gold"}],
    });
    for (name, nodes) in recipes.as_object().unwrap().iter().filter(|(k, _)| k.contains(&only)) {
        let add = json!({"commands": [{"cmd": "add_object", "id": "x", "nodes": nodes}]});
        let mut faces = 0;
        let ms = best(3, || {
            let mut s = Session::default();
            call(&mut s, &human, "apply", add.clone());
            faces = s.pass().unwrap().object("x").unwrap().1.faces.len();
        });
        let mut s = Session::default();
        call(&mut s, &human, "apply", add);
        let mesh = s.pass().unwrap().object("x").unwrap().1;
        let shown = best(3, || drop(inspect::render_bytes(&mesh, None, false, false)));
        let checked = best(2, || drop(inspect::mesh_issues(&mesh)));
        let bots = best(3, || drop(call(&mut Session::default(), &bot, "apply", json!({"commands": [{"cmd": "add_object", "id": "x", "nodes": nodes}]}))));
        row(name, ms, format!("{faces} faces; with the answer for an agent {bots:.1} ms; for the screen {shown:.1} ms; checks for agents {checked:.1} ms"));
    }

    // ---- one cut alone, both balls already there ----
    if "cut alone 131k".contains(&only) {
        let ball = |radius| geom::run(&serde_json::from_value(json!({"op": "sphere", "radius": radius, "segments": 512, "rings": 256})).unwrap(), "s", &[]).unwrap();
        let moved = geom::run(&serde_json::from_value(json!({"op": "transform", "translate": [0.7, 0.1, 0.3]})).unwrap(), "t", &[ball(0.8).into()]).unwrap();
        let both = [ball(1.0).into(), moved.into()];
        for mode in [BoolMode::Difference, BoolMode::Union, BoolMode::Intersection] {
            let mut times: Vec<f64> = (0..15).map(|_| best(1, || drop(geom::boolean(&["a", "b"], &both, mode).unwrap()))).collect();
            times.sort_by(f64::total_cmp);
            row(&format!("cut alone 131k, {mode:?}"), times[7], format!("median of 15; best {:.1} ms", times[0]));
        }
    }

    // ---- many objects ----
    for n in [100, 1000, 5000] {
        let name = format!("scene of {n}");
        if !name.contains(&only) {
            continue;
        }
        let side = (n as f64).sqrt().ceil();
        let build = json!({"commands": [
            {"cmd": "set_param", "name": "s", "value": 0.4},
            {"cmd": "repeat", "for": "k", "count": n / 100, "commands": [{"cmd": "repeat", "for": "j", "count": 100, "commands": [{"cmd": "add_object", "id": "o{k*100+j}", "material": "oak", "position": [format!("=(k*100+j)%{side}"), format!("=floor((k*100+j)/{side})"), 0],
                "nodes": [{"op": "box", "size": ["=s", "=s", "=0.2+0.01*(j%50)"]}, {"op": "bevel", "width": 0.02, "segments": 2}]}]}]}]});
        let mut s = Session::default();
        let t = Instant::now();
        call(&mut s, &bot, "apply", build);
        row(&format!("{name}: build"), t.elapsed().as_secs_f64() * 1000.0, String::new());
        let mut x = 0.0;
        let mut step = |s: &mut Session, who: &Actor| {
            x += 0.01;
            call(s, who, "apply", json!({"commands": [{"cmd": "update_object", "id": "o7", "position": [x, 0, 1]}]}));
        };
        row(&format!("{name}: agent moves one"), best(5, || step(&mut s, &bot)), String::new());
        row(&format!("{name}: person moves one"), best(5, || step(&mut s, &human)), String::new());
        let mut w = 0.02;
        call(&mut s, &bot, "scene", Value::Null);
        row(&format!("{name}: change one step"), best(5, || {
            w += 0.0001;
            call(&mut s, &bot, "apply", json!({"commands": [{"cmd": "update_node", "object": "o7", "node": "bevel1", "set": {"width": w}}]}));
        }), String::new());
        let mut p = 0.4;
        row(&format!("{name}: change shared parameter"), best(2, || {
            p += 0.001;
            call(&mut s, &human, "apply", json!({"commands": [{"cmd": "set_param", "name": "s", "value": p}]}));
        }), String::new());
        for m in ["scene", "document", "view", "validate"] {
            let mut size = 0;
            let ms = best(2, || size = call(&mut s, &human, m, Value::Null).to_string().len());
            row(&format!("{name}: {m}"), ms, format!("{} kB", size / 1000));
        }
        row(&format!("{name}: undo"), best(1, || drop(call(&mut s, &human, "undo", Value::Null))), String::new());
        let dir = std::env::temp_dir();
        let (velune, glb) = (dir.join("perf.velune"), dir.join("perf.glb"));
        row(&format!("{name}: save"), best(2, || drop(call(&mut s, &human, "save", json!({"path": velune, "overwrite": true})))), String::new());
        row(&format!("{name}: export glb"), best(1, || drop(call(&mut s, &human, "export", json!({"path": glb, "overwrite": true})))), format!("{} kB", glb.metadata().unwrap().len() / 1000));
        row(&format!("{name}: open, cold"), best(1, || drop(call(&mut Session::default(), &human, "open", json!({"path": velune})))), String::new());
        call(&mut s, &human, "apply", json!({"commands": [{"cmd": "motion", "ids": (0..n).step_by(10).map(|i| format!("o{i}")).collect::<Vec<_>>(), "motion": "spin"}, {"cmd": "set_timeline", "duration": 4}]}));
        row(&format!("{name}: bake 4 s, 10 % move"), best(1, || drop(view::bake(s.evaluator(), s.doc()).unwrap())), String::new());
    }
}
