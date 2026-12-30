//! The agent-facing tools. Few and general: one tool changes things, the rest look.
use crate::app::App;
use crate::draft;
use anyhow::{Context, Result, bail};
use base64::{Engine, prelude::BASE64_STANDARD};
use velune_core::doc::Kind;
use velune_core::reference;
use velune_core::session::Actor;
use velune_render::Camera;
use glam::Vec3;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

pub const INSTRUCTIONS: &str = "Velune is a 3D modeling and animation app you share live with a person. \
Call guide once: it lists everything you need on one page. Then apply commands in labelled transactions (with render:{} to see the result in the same call), \
and run validate before you say something is done.";

/// (name, description, input schema). Every session starts by reading this, so each word has to earn its place.
pub fn list() -> Vec<(&'static str, String, Value)> {
    let object = |p: Value, required: &[&str]| if required.is_empty() { json!({"type": "object", "properties": p}) } else { json!({"type": "object", "properties": p, "required": required}) };
    let text = json!({"type": "string"});
    let number = json!({"type": "number"});
    let whole = json!({"type": "integer"});
    let flag = json!({"type": "boolean"});
    let any = json!({"type": "object"});
    let ids = json!({"type": "array", "items": text});
    let list = json!({"type": "array", "items": number});
    let one_of = |names: &[&str]| json!({"type": "string", "enum": names});
    let about = |mut v: Value, about: &str| {
        v["description"] = about.into();
        v
    };
    let time = about(number.clone(), "second of the animation");
    vec![
        ("guide", format!("How to model here, on one page; read it before the first apply. Topics for more: {}, or the name of any command or op.", reference::TOPICS.join(", ")),
         object(json!({"topic": text}), &[])),
        ("scene", "Everything in the project: objects with size, position, recipe and errors; parameters; materials; what others changed since you last looked.".into(),
         object(json!({"find": about(text.clone(), "part of an id or name")}), &[])),
        ("inspect", "One object in full: steps, tags with area/centre/normal, problems. With select, the matching faces.".into(),
         object(json!({"object": text, "select": any, "node": about(text.clone(), "a step of the recipe"), "limit": whole, "time": time}), &["object"])),
        ("measure", "Distance between {\"object\":id,\"at\":\"top\"} or {\"point\":[x,y,z]}; for two objects also the gap between surfaces and the overlap volume.".into(),
         object(json!({"from": any, "to": any, "time": time}), &["from", "to"])),
        ("apply", "Run commands (see guide) in order as one undoable transaction, all or nothing. Answers with size, volume and problems of what changed.".into(),
         object(json!({"commands": {"type": "array", "items": any}, "label": about(text.clone(), "what this does, for the history"), "dry_run": flag,
                       "render": about(any.clone(), "also answer with a picture: arguments of render, or {}")}), &["commands"])),
        ("render", "Picture of the scene; several views or times are tiled.".into(),
         object(json!({"views": about(ids.clone(), "iso (default) iso_back front back left right top bottom camera:<id>"), "times": about(list.clone(), "seconds of the animation"),
                       "eye": list, "target": list, "fov": number, "objects": about(ids.clone(), "frame these"), "isolate": about(flag.clone(), "hide all but `objects`"),
                       "quality": about(one_of(&["draft", "low", "medium", "high"]), "draft (default): plain colours at once, to check shapes; high: materials, light and shadows, to judge the look"),
                       "style": one_of(&["shaded", "edges", "wireframe"]), "grid": flag, "width": whole, "height": whole, "path": about(text.clone(), "also write this .png")}), &[])),
        ("validate", "Find problems: open or non-manifold edges, inside-out or self-intersecting solids, floating parts, broken recipes.".into(),
         object(json!({"objects": ids, "time": time}), &[])),
        ("history", "list (default), undo, redo, rollback (to transaction `id`, 0 = start) or proposal (outcome of proposal `id`; `wait` up to 50 seconds). You can only undo your own work.".into(),
         object(json!({"action": one_of(&["list", "undo", "redo", "rollback", "proposal"]), "id": whole, "wait": whole}), &[])),
        ("file", "new, open, save (project), import (glb gltf obj stl), export (glb with animation, obj, stl, or mp4 video of the timeline). Paths are absolute.".into(),
         object(json!({"action": one_of(&["new", "open", "save", "import", "export"]), "path": text, "overwrite": flag, "name": about(text.clone(), "for an import"),
                       "objects": about(ids.clone(), "export only these"), "camera": about(text.clone(), "mp4: id of a camera"), "width": whole, "height": whole, "fps": whole}), &["action"])),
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
            quality: "draft".into(),
            grid: false,
            fov: 35.0,
            width: 800,
            height: 600,
            path: None,
        }
    }
}

/// A camera that sees a whole box from a direction, as close as it can.
pub fn framed((min, max): (Vec3, Vec3), (w, h): (u32, u32), fov: f32, dir: Vec3, target: Option<Vec3>) -> Camera {
    let target = target.unwrap_or((min + max) / 2.0);
    let back = dir.normalize();
    let side = Vec3::Z.cross(back).normalize_or(Vec3::X);
    let tall = (fov.to_radians() / 2.0).tan();
    let (tall, wide) = (Vec3::cross(back, side) / tall, side / (tall * w as f32 / h as f32));
    let corner = |i: usize| Vec3::new(if i & 1 == 0 { min.x } else { max.x }, if i & 2 == 0 { min.y } else { max.y }, if i & 4 == 0 { min.z } else { max.z }) - target;
    let distance = (0..8).map(corner).map(|c| c.dot(back) + c.dot(tall).abs().max(c.dot(wide).abs())).fold(1e-3, f32::max);
    Camera { eye: (target + back * distance * 1.08).into(), target: target.into(), fov, ..Default::default() }
}

/// What one moment looks like.
enum Look {
    Draft(Vec<Arc<draft::Part>>),
    Real(Value),
}

pub fn render(app: &App, args: Value) -> Result<Value> {
    let a: RenderArgs = serde_json::from_value(args).context("bad arguments")?;
    let times: Vec<Option<f64>> = if a.times.is_empty() { vec![None] } else { a.times.iter().map(|t| Some(*t)).collect() };
    if a.views.is_empty() || a.views.len() > 6 || a.views.len() * times.len() > 16 {
        bail!("ask for 1 to 6 views and at most 16 pictures");
    }
    let (w, h) = (a.width.clamp(64, 2048), a.height.clamp(64, 2048));
    let fov = a.fov.clamp(5.0, 120.0);
    // The graphics card draws what a draft does not show.
    let effects = app.session().doc().objects.values().any(|o| matches!(o.kind, Kind::Effect(_)));
    let draft = a.quality == "draft" && a.style != "wireframe" && !a.grid && !effects;
    let quality = if a.quality == "draft" { "low" } else { &a.quality };
    let mut bounds: Option<(glam::DVec3, glam::DVec3)> = None;
    let mut errors = serde_json::Map::new();
    let mut moments = vec![];
    for time in &times {
        let (ev, doc) = {
            let s = app.session();
            (s.evaluator().clone(), s.doc().clone())
        };
        let doc = time.map_or(Ok(doc.clone()), |t| velune_core::anim::at(&doc, &ev, t).map(Arc::new))?;
        let pass = ev.pass(&doc)?;
        // Rain is around the scene; only a picture of nothing else shows its whole box.
        let shown = |weather: bool| -> Vec<&String> {
            let counts = |o: &velune_core::doc::Object| match &o.kind {
                Kind::Mesh { .. } => !weather,
                Kind::Effect(e) => e.is_weather() == weather,
                _ => false,
            };
            doc.objects.iter().filter(|(id, o)| counts(o) && doc.shown(id)).map(|o| o.0).collect()
        };
        let things = if a.objects.is_empty() { Some(shown(false)).filter(|s| !s.is_empty()).unwrap_or_else(|| shown(true)) } else { a.objects.iter().collect() };
        for id in things {
            match velune_core::inspect::world_bounds(&pass, id) {
                Ok(Some((lo, hi))) => bounds = Some(bounds.map_or((lo, hi), |(x, y)| (x.min(lo), y.max(hi)))),
                Ok(None) => {}
                Err(e) if !a.objects.is_empty() => return Err(e),
                Err(e) => { errors.insert(id.clone(), json!(format!("{e:#}"))); }
            }
        }
        let cameras = a.views.iter().map(|v| {
            let Some(id) = v.strip_prefix("camera:") else { return Ok(None) };
            let Kind::Camera(c) = &pass.doc.object(id)?.kind else { bail!("'{id}' is not a camera") };
            Ok(Some((pass.world(id)?, c.clone())))
        }).collect::<Result<Vec<_>>>()?;
        let only: Option<BTreeSet<String>> = (a.isolate && !a.objects.is_empty()).then(|| a.objects.iter().flat_map(|o| pass.doc.subtree(o)).collect());
        if draft {
            moments.push((Look::Draft(draft::parts(&pass, only.as_ref(), &app.drafts)), cameras));
            continue;
        }
        let mut scene = app.session().view(None, *time)?;
        if let Some(keep) = only {
            for list in ["objects", "effects"] {
                scene[list].as_array_mut().unwrap().retain(|o| o["id"].as_str().is_some_and(|id| keep.contains(id)));
            }
        }
        scene["options"] = json!({"grid": a.grid, "wireframe": a.style == "wireframe", "edges": a.style == "edges", "quality": quality});
        moments.push((Look::Real(scene), cameras));
    }
    let (min, max) = bounds.map(|(a, b)| (a.as_vec3(), b.as_vec3())).context("nothing visible to render")?;
    let center = (min + max) / 2.0;
    let radius = ((max - min).length() / 2.0).max(1e-3);
    let mut tiles = vec![];
    for (look, cameras) in &moments {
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
        match look {
            Look::Draft(parts) => tiles.extend(draft::draw(parts, &seen, w, h, (min, max))),
            Look::Real(scene) => tiles.extend(app.render(scene, &seen, w, h)?.into_iter().map(|t| t.as_chunks::<4>().0.iter().map(|p| [p[0], p[1], p[2]]).collect())),
        }
    }
    let cols = (tiles.len() as f32).sqrt().ceil() as u32;
    let rows = (tiles.len() as u32).div_ceil(cols);
    let (tw, th) = (cols * w, rows * h);
    let mut img = vec![[0u8; 3]; (tw * th) as usize];
    for (i, t) in tiles.iter().enumerate() {
        let (x, y) = (i as u32 % cols * w, i as u32 / cols * h);
        for (row, line) in t.chunks(w as usize).enumerate() {
            let at = ((y + row as u32) * tw + x) as usize;
            img[at..at + w as usize].copy_from_slice(line);
        }
    }
    let png = velune_core::io::image::encode(tw, th, img.as_flattened(), image::ExtendedColorType::Rgb8)?;
    let when = if a.times.is_empty() { String::new() } else { format!(" at {:?} s, all views of a moment together", a.times) };
    let mut note = format!("views (left to right, top to bottom): {}{when}; framed box {min} to {max}", a.views.join(", "));
    if let Some(p) = a.path {
        if p.extension().is_none_or(|e| e != "png") || !p.is_absolute() {
            bail!("path must be absolute and end in .png");
        }
        if p.exists() {
            bail!("{} already exists", p.display());
        }
        velune_core::io::write(&p, &png, false)?;
        note += &format!("; written to {}", p.display());
    }
    if !errors.is_empty() {
        note += &format!("; not drawn because of errors: {}", Value::from(errors));
    }
    if draft {
        note += "; a draft: quality high shows materials, light and shadows";
    }
    Ok(json!([{"type": "image", "data": BASE64_STANDARD.encode(png), "mimeType": "image/png"}, {"type": "text", "text": note}]))
}
