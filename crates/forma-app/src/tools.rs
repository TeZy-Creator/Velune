//! The agent-facing tools. Few and general: one tool changes things, the rest look.
use crate::app::App;
use anyhow::{Context, Result, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use forma_core::reference;
use forma_core::session::Actor;
use forma_render::Camera;
use glam::Vec3;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

pub const INSTRUCTIONS: &str = "FORMA is a 3D modeling and animation app you share live with a person. \
Call guide once: it lists everything you need on one page. Then apply commands in labelled transactions (with render:{} to see the result in the same call), \
and run validate before you say something is done.";

/// (name, description, input schema)
pub fn list() -> Vec<(&'static str, String, Value)> {
    let anchor = json!({"type": "object", "description": "{\"object\": id, \"at\": \"top\"} or {\"point\": [x,y,z]}"});
    let object = |p: Value, required: &[&str]| json!({"type": "object", "properties": p, "required": required, "additionalProperties": false});
    let time = json!({"type": "number", "description": "Second of the animation; default: at rest"});
    let num3 = json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3});
    vec![
        ("guide", format!("How to model here, on one page; read before the first apply. For more detail pass a topic ({}) or the name of any command or op.", reference::TOPICS.join(", ")),
         object(json!({"topic": {"type": "string"}}), &[])),
        ("scene", "Everything in the project: objects with size, position, recipe and errors; parameters; materials; what others changed since you last looked.".into(),
         object(json!({"find": {"type": "string", "description": "Only objects with this in their id or name"}}), &[])),
        ("inspect", "One object in full: recipe steps, tags with area/centre/normal, problems. With `select` (and optionally `node`, a step of the recipe) lists the matching faces instead.".into(),
         object(json!({"object": {"type": "string"}, "select": {"type": "object", "description": "see guide topic select"},
                       "node": {"type": "string"}, "limit": {"type": "integer"}, "time": time}), &["object"])),
        ("measure", "Distance between two anchors; for two objects also the gap between surfaces and the overlap volume.".into(),
         object(json!({"from": anchor, "to": anchor, "time": time}), &["from", "to"])),
        ("apply", ("Change the project: runs commands in order as one atomic, undoable transaction and reports size, volume and problems of what changed. \
          Commands: add_object update_object delete_objects duplicate transform_objects place repeat add_node update_node remove_node bake set_material delete_material set_param delete_param set_environment animate motion pose set_timeline rig. \
          Parameters are in guide.").into(),
         object(json!({"label": {"type": "string", "description": "What this does, for the person reading the history"},
                       "commands": {"type": "array", "items": {"type": "object", "properties": {"cmd": {"type": "string"}}, "required": ["cmd"]}},
                       "dry_run": {"type": "boolean", "description": "Report the result without changing anything"},
                       "render": {"type": "object", "description": "Also answer with a picture of the result: arguments of render, or {} for the usual view. Saves a call"}}), &["commands"])),
        ("render", "Picture of the scene. Several views are tiled into one image.".into(),
         object(json!({"views": {"type": "array", "items": {"type": "string"}, "description": "iso (default) iso_back front back left right top bottom, or camera:<object id>"},
                       "times": {"type": "array", "items": {"type": "number"}, "description": "Seconds of the animation; each gives its own picture, e.g. [0, 0.5, 1] to check a movement. At most 16 pictures"},
                       "eye": num3, "target": num3,
                       "objects": {"type": "array", "items": {"type": "string"}, "description": "Frame these objects"},
                       "isolate": {"type": "boolean", "description": "Hide everything but `objects`"},
                       "style": {"type": "string", "enum": ["shaded", "edges", "wireframe"]}, "grid": {"type": "boolean", "description": "Show the ground grid"},
                       "fov": {"type": "number"}, "width": {"type": "integer"}, "height": {"type": "integer"},
                       "path": {"type": "string", "description": "Also write the picture to this .png file"}}), &[])),
        ("validate", "Find problems: open or non-manifold edges, inside-out or self-intersecting solids, floating parts, broken recipes.".into(),
         object(json!({"objects": {"type": "array", "items": {"type": "string"}}, "time": time}), &[])),
        ("history", "Transactions and pending proposals. action: list (default), undo, redo, rollback (to a transaction id, 0 = start), or proposal (outcome of a proposal; `wait` seconds for a decision). You can only undo your own work.".into(),
         object(json!({"action": {"type": "string", "enum": ["list", "undo", "redo", "rollback", "proposal"]},
                       "id": {"type": "integer"}, "wait": {"type": "integer", "maximum": 50}}), &[])),
        ("file", "Projects and exchange formats. action: new, open, save (.forma), import (glb gltf obj stl), export (glb with animation, obj, stl, or mp4 video of the timeline).".into(),
         object(json!({"action": {"type": "string", "enum": ["new", "open", "save", "import", "export"]},
                       "path": {"type": "string", "description": "Absolute path"}, "overwrite": {"type": "boolean"},
                       "name": {"type": "string", "description": "import: name for the result"},
                       "objects": {"type": "array", "items": {"type": "string"}, "description": "export: only these"},
                       "camera": {"type": "string", "description": "mp4: id of a camera; default: the first one, or a view of everything"},
                       "width": {"type": "integer"}, "height": {"type": "integer"}, "fps": {"type": "integer"}}), &["action"])),
    ]
}

/// Runs a tool and returns MCP content blocks as JSON.
pub async fn call(app: Arc<App>, agent: &str, name: &str, args: Value) -> Result<Value> {
    let wait = args["wait"].as_u64().unwrap_or(0).min(50);
    if name == "history" && args["action"] == "proposal" && wait > 0 {
        let mut changed = app.changed.subscribe();
        let actor = Actor::Agent(agent.into());
        let pending = || matches!(app.call(&actor, "proposal", args.clone()), Ok(v) if v["status"] == "pending");
        let _ = tokio::time::timeout(Duration::from_secs(wait), async {
            while pending() && changed.changed().await.is_ok() {}
        })
        .await;
    }
    let (agent, name) = (agent.to_string(), name.to_string());
    // Geometry can take seconds; it must not block the async workers.
    tokio::task::spawn_blocking(move || {
        let r = run(&app, &agent, &name, args.clone());
        app.log(&agent, summary(&name, &args), r.is_ok());
        if name == "apply" {
            app.warm_up();
        }
        r
    })
    .await?
}

fn summary(name: &str, a: &Value) -> String {
    let detail = match name {
        "apply" => a["label"].as_str().map(String::from).unwrap_or_else(|| {
            format!("{} commands", a["commands"].as_array().map_or(0, Vec::len))
        }),
        "inspect" => a["object"].as_str().unwrap_or("").into(),
        "guide" => a["topic"].as_str().unwrap_or("start").into(),
        "history" | "file" => [&a["action"], &a["path"]].iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(" "),
        _ => String::new(),
    };
    format!("{name} {detail}").trim().into()
}

fn run(app: &App, agent: &str, name: &str, args: Value) -> Result<Value> {
    let actor = Actor::Agent(agent.into());
    let mut args = if args.is_null() { json!({}) } else { args };
    let o = args.as_object_mut().context("arguments must be an object")?;
    let action = o.shift_remove("action").and_then(|v| v.as_str().map(String::from));
    let picture = if name == "apply" { o.shift_remove("render").filter(|r| !r.is_null()) } else { None };
    let out = match (name, action.as_deref()) {
        ("scene" | "inspect" | "measure" | "apply" | "validate" | "guide", None) => app.call(&actor, name, args)?,
        ("render", None) => return render(app, args),
        ("history", None | Some("list")) => app.call(&actor, "history", Value::Null)?,
        ("history", Some("rollback")) => app.call(&actor, "rollback", json!({"to": args["id"]}))?,
        ("history", Some(a @ ("undo" | "redo"))) => app.call(&actor, a, Value::Null)?,
        ("history", Some("proposal")) => app.call(&actor, "proposal", args)?,
        ("file", Some(a @ ("new" | "open" | "save" | "import" | "export"))) => {
            if let Some(p) = args["path"].as_str()
                && !std::path::Path::new(p).is_absolute()
            {
                bail!("path must be absolute");
            }
            app.call(&actor, a, args)?
        }
        (_, Some(a)) => bail!("{name} has no action '{a}'"),
        _ => bail!("unknown tool '{name}', or its action is missing"),
    };
    let text = out.as_str().map_or_else(|| out.to_string(), String::from);
    let mut blocks = vec![json!({"type": "text", "text": text})];
    if let Some(p) = picture.filter(|_| out["status"] == "applied" || out["status"] == "unchanged") {
        // The change stands even if the picture fails.
        match render(app, p) {
            Ok(Value::Array(more)) => blocks.extend(more),
            Ok(_) => {}
            Err(e) => blocks.push(json!({"type": "text", "text": format!("no picture: {e:#}")})),
        }
    }
    Ok(blocks.into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct RenderArgs {
    views: Vec<String>,
    times: Vec<f64>,
    eye: Option<Vec3>,
    target: Option<Vec3>,
    objects: Vec<String>,
    isolate: bool,
    style: String,
    quality: String,
    grid: bool,
    fov: f32,
    width: u32,
    height: u32,
    path: Option<std::path::PathBuf>,
}

impl Default for RenderArgs {
    fn default() -> Self {
        Self {
            views: vec!["iso".into()],
            times: vec![],
            eye: None,
            target: None,
            objects: vec![],
            isolate: false,
            style: "shaded".into(),
            quality: "high".into(),
            grid: false,
            fov: 35.0,
            width: 800,
            height: 600,
            path: None,
        }
    }
}

/// A camera that sees a whole box from a direction.
pub fn framed((min, max): (Vec3, Vec3), (w, h): (u32, u32), fov: f32, dir: Vec3, target: Option<Vec3>) -> Camera {
    let radius = ((max - min).length() / 2.0).max(1e-3);
    let narrow = (w as f32 / h as f32).min(1.0);
    let distance = radius / ((fov.to_radians() / 2.0).tan() * narrow).atan().sin() * 1.05;
    let target = target.unwrap_or((min + max) / 2.0);
    Camera { eye: (target + dir.normalize() * distance).into(), target: target.into(), fov, ..Default::default() }
}

pub fn render(app: &App, args: Value) -> Result<Value> {
    let a: RenderArgs = serde_json::from_value(args).context("bad arguments")?;
    let times: Vec<Option<f64>> = if a.times.is_empty() { vec![None] } else { a.times.iter().map(|t| Some(*t)).collect() };
    if a.views.is_empty() || a.views.len() > 6 || a.views.len() * times.len() > 16 {
        bail!("ask for 1 to 6 views and at most 16 pictures");
    }
    let (w, h) = (a.width.clamp(64, 2048), a.height.clamp(64, 2048));
    let fov = a.fov.clamp(5.0, 120.0);
    let mut bounds: Option<(glam::DVec3, glam::DVec3)> = None;
    let mut moments = vec![];
    for time in &times {
        let mut s = app.session();
        let mut scene = s.view(None, *time)?;
        let doc = s.moment(*time)?;
        let pass = s.evaluator().pass(&doc)?;
        let framed: Vec<String> = if a.objects.is_empty() {
            scene["objects"].as_array().unwrap().iter().filter_map(|o| o["id"].as_str().map(String::from)).collect()
        } else {
            a.objects.clone()
        };
        for id in &framed {
            if let Some((lo, hi)) = forma_core::inspect::world_bounds(&pass, id)? {
                bounds = Some(bounds.map_or((lo, hi), |(x, y)| (x.min(lo), y.max(hi))));
            }
        }
        let cameras = a.views.iter().map(|v| {
            let Some(id) = v.strip_prefix("camera:") else { return Ok(None) };
            let forma_core::doc::Kind::Camera(c) = &pass.doc.object(id)?.kind else { bail!("'{id}' is not a camera") };
            Ok(Some((pass.world(id)?, c.clone())))
        }).collect::<Result<Vec<_>>>()?;
        if a.isolate && !a.objects.is_empty() {
            let keep: std::collections::BTreeSet<String> = a.objects.iter().flat_map(|o| pass.doc.subtree(o)).collect();
            scene["objects"].as_array_mut().unwrap().retain(|o| o["id"].as_str().is_some_and(|id| keep.contains(id)));
        }
        scene["options"] = json!({"grid": a.grid, "wireframe": a.style == "wireframe", "edges": a.style == "edges", "quality": a.quality});
        moments.push((scene, cameras));
    }
    let (min, max) = bounds.map(|(a, b)| (a.as_vec3(), b.as_vec3())).context("nothing visible to render")?;
    let center = (min + max) / 2.0;
    let radius = ((max - min).length() / 2.0).max(1e-3);
    let mut tiles = vec![];
    for (scene, cameras) in &moments {
        let mut seen = vec![];
        for (view, camera) in a.views.iter().zip(cameras) {
            let camera = if let Some((m, c)) = camera {
                let eye = m.translation.as_vec3();
                let dir = -m.matrix3.z_axis.as_vec3().normalize();
                Camera { eye: eye.into(), target: (eye + dir * radius.max(1.0)).into(), up: m.matrix3.y_axis.as_vec3().normalize().into(), fov: c.fov as f32, ortho: None,
                    aperture: c.aperture as f32, focus: Some(c.focus.map_or((center - eye).dot(dir).max(0.1), |f| f as f32)) }
            } else if let Some(eye) = a.eye {
                Camera { eye: eye.into(), target: a.target.unwrap_or(center).into(), up: [0.0, 0.0, 1.0], fov, ortho: None, ..Default::default() }
            } else {
                let (dir, flat) = match view.as_str() {
                    "iso" => (Vec3::new(0.75, -1.0, 0.6), false),
                    "iso_back" => (Vec3::new(-0.75, 1.0, 0.6), false),
                    "front" => (Vec3::NEG_Y, true),
                    "back" => (Vec3::Y, true),
                    "left" => (Vec3::NEG_X, true),
                    "right" => (Vec3::X, true),
                    "top" => (Vec3::Z, true),
                    "bottom" => (Vec3::NEG_Z, true),
                    _ => bail!("unknown view '{view}' (iso iso_back front back left right top bottom camera:<id>)"),
                };
                let up = if dir.z.abs() > 0.9 { Vec3::Y * dir.z } else { Vec3::Z };
                let ortho = flat.then(|| {
                    // Exact fit of the box as seen from this side.
                    let (right, up) = (up.cross(dir).normalize().abs(), up.abs());
                    let size = max - min;
                    size.dot(up).max(size.dot(right) * h as f32 / w as f32).max(1e-3) * 1.12
                });
                Camera { up: up.into(), ortho, ..framed((min, max), (w, h), fov, dir, a.target) }
            };
            seen.push(camera);
        }
        tiles.extend(app.render(scene, &seen, w, h)?);
    }
    let cols = (tiles.len() as f32).sqrt().ceil() as u32;
    let rows = (tiles.len() as u32).div_ceil(cols);
    let mut img = image::RgbaImage::new(cols * w, rows * h);
    for (i, t) in tiles.into_iter().enumerate() {
        let t = image::RgbaImage::from_raw(w, h, t).context("renderer returned a wrong size")?;
        image::imageops::replace(&mut img, &t, (i as u32 % cols * w) as i64, (i as u32 / cols * h) as i64);
    }
    let (tw, th) = img.dimensions();
    let rgb: Vec<u8> = img.as_raw().as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    let png = forma_core::io::image::encode(tw, th, &rgb, image::ExtendedColorType::Rgb8)?;
    let when = if a.times.is_empty() { String::new() } else { format!(" at {:?} s, all views of a moment together", a.times) };
    let mut note = format!("views (left to right, top to bottom): {}{when}; framed box {min} to {max}", a.views.join(", "));
    if let Some(p) = a.path {
        if p.extension().is_none_or(|e| e != "png") || !p.is_absolute() {
            bail!("path must be absolute and end in .png");
        }
        if p.exists() {
            bail!("{} already exists", p.display());
        }
        forma_core::io::write(&p, &png)?;
        note += &format!("; written to {}", p.display());
    }
    for (scene, _) in &moments {
        if scene["errors"].as_object().is_some_and(|e| !e.is_empty()) {
            note += &format!("; not drawn because of errors: {}", scene["errors"]);
            break;
        }
    }
    Ok(json!([{"type": "image", "data": BASE64_STANDARD.encode(png), "mimeType": "image/png"}, {"type": "text", "text": note}]))
}
