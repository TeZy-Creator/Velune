//! The written reference agents read, generated from the types so that it cannot drift from the code.
use crate::command::Command;
use crate::doc::{Anchor, Camera, Environment, Light, Material};
use crate::effect::Effect;
use crate::{look, pieces};
use crate::op::{Blob, Op, Stroke};
use crate::select::Select;
use crate::sim::Physics;
use schemars::{JsonSchema, schema_for};
use serde_json::{Value, json};

/// Ops that start a recipe and take no input.
pub const GENERATORS: &[&str] = &[
    "box", "sphere", "cylinder", "torus", "plane", "extrude_profile", "revolve", "sweep", "loft", "blob", "terrain",
    "text", "helix", "hull", "mesh", "object", "stored",
];

fn schema<T: JsonSchema>() -> Value {
    serde_json::to_value(schema_for!(T)).unwrap()
}

/// Schema of every op, for UI forms: {name: {doc, generator, properties, required}}.
pub fn ops() -> Value {
    let s = schema::<Op>();
    let mut out = serde_json::Map::new();
    for v in s["oneOf"].as_array().unwrap() {
        let name = v["properties"]["op"]["const"].as_str().unwrap();
        let mut props = v["properties"].clone();
        props.as_object_mut().unwrap().shift_remove("op");
        out.insert(
            name.into(),
            json!({"doc": v["description"], "generator": GENERATORS.contains(&name), "properties": props, "required": v["required"]}),
        );
    }
    let table = |t: &[(&str, fn() -> Value)]| t.iter().map(|(k, v)| (k.to_string(), v())).collect::<serde_json::Map<_, _>>();
    json!({"ops": out, "defs": s["$defs"], "materials": table(look::MATERIALS), "environments": table(look::ENVIRONMENTS), "pieces": pieces::list(),
           "textures": velune_texture::NAMES})
}

fn type_name(p: &Value, defs: &Value) -> String {
    if let Some(r) = p["$ref"].as_str() {
        let name = r.rsplit('/').next().unwrap();
        let d = &defs[name];
        // Spell out choices: "x|y|z" says more than "Axis".
        let plain = d["enum"].as_array().map(|a| a.iter().collect::<Vec<_>>());
        let documented = || d["oneOf"].as_array().map(|a| a.iter().map(|v| &v["const"]).collect::<Vec<_>>());
        let all: Vec<&str> = plain.or_else(documented).into_iter().flatten().filter_map(Value::as_str).collect();
        return if all.is_empty() { name.to_lowercase() } else { all.join("|") };
    }
    if let Some(any) = p["anyOf"].as_array() {
        let t: Vec<_> = any.iter().filter(|v| v["type"] != "null").map(|v| type_name(v, defs)).collect();
        return t.join("|");
    }
    let kind = match &p["type"] {
        Value::Array(a) => a.iter().find(|t| *t != "null").and_then(Value::as_str).unwrap_or("any"),
        v => v.as_str().unwrap_or("any"),
    };
    match (kind, p["maxItems"].as_u64()) {
        ("array", Some(n)) if n > 3 || p["items"]["type"] == "array" => format!("[{}]", vec![type_name(&p["items"], defs); n as usize].join(",")),
        ("array", Some(n)) => ["", "", "xy", "xyz"][n as usize].into(),
        ("array", None) => format!("[{}…]", type_name(&p["items"], defs)),
        ("number", _) => "num".into(),
        ("integer", _) => "int".into(),
        ("boolean", _) => "bool".into(),
        ("string", _) => "text".into(),
        (k, _) => k.into(),
    }
}

/// `short` leaves out the prose: enough to write a call, a fifth of the length.
fn line(name: &str, v: &Value, tag: &str, short: bool, defs: &Value) -> String {
    let required: Vec<&str> = v["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut notes = String::new();
    let mut params = vec![];
    for (k, p) in v["properties"].as_object().into_iter().flatten().filter(|(k, _)| *k != tag) {
        let mark = if required.contains(&k.as_str()) { "" } else { "?" };
        let default = match &p["default"] {
            Value::Null => String::new(),
            d if d.is_object() || d == &json!([]) => String::new(),
            // A zero says nothing that "optional" does not.
            d if *d == json!(false) || *d == json!(0.0) || *d == json!([0.0, 0.0, 0.0]) => String::new(),
            d => format!("={}", d.to_string().replace(".0", "").replace('"', "")),
        };
        params.push(format!("{k}{mark}:{}{default}", type_name(p, defs)));
        if let Some(d) = p["description"].as_str() {
            notes += &format!("\n    {k}: {}", d.replace('\n', " "));
        }
    }
    if short {
        return format!("{name}{{{}}}\n", params.join(", "));
    }
    let doc = v["description"].as_str().unwrap_or("").replace('\n', " ");
    format!("- {name} {{{}}} — {doc}{notes}\n", params.join(", "))
}

fn list<T: JsonSchema>(tag: &str, short: bool, keep: impl Fn(&str) -> bool) -> String {
    let s = schema::<T>();
    let variants = s["oneOf"].as_array().unwrap();
    let name = |v: &Value| v["properties"][tag]["const"].as_str().unwrap().to_string();
    variants.iter().filter(|v| keep(&name(v))).map(|v| line(&name(v), v, tag, short, &s["$defs"])).collect()
}

fn fields<T: JsonSchema>(name: &str) -> String {
    let s = schema::<T>();
    line(name, &s, "", false, &s["$defs"])
}

fn brief<T: JsonSchema>(name: &str) -> String {
    let s = schema::<T>();
    line(name, &s, "", true, &s["$defs"])
}

pub const TOPICS: &[&str] = &["start", "commands", "generators", "modifiers", "select", "looks", "animation", "physics", "effects"];

/// A topic, or the full entry of any command or op by name.
pub fn topic(name: &str) -> Option<String> {
    Some(match name {
        "start" => format!(
            "{START}\nAll commands (? = optional, xyz = [x,y,z]):\n{}\nOps that start a recipe:\n{}\nOps that change the step before:\n{}\n\
             Used above: {}{}{}{}{}{}{}\
             select picks faces or edges: {{side|tag|normal|along|sharper_than|within|material|rim|invert}}, e.g. {{\"side\":\"top\",\"rim\":true}}, \
             {{\"along\":[0,0,1]}} (vertical edges), {{\"tag\":\"extrude1.cap\"}}. {{}} = everything.\n\
             Material presets: {}\nLight presets: {}\nTextures: {}\nLibrary for add_piece: {}\n\
             More detail when a call is refused or unclear: guide with a command or op name, or a topic ({}).",
            list::<Command>("cmd", true, |_| true),
            list::<Op>("op", true, |n| GENERATORS.contains(&n) && n != "stored"),
            list::<Op>("op", true, |n| !GENERATORS.contains(&n)),
            brief::<Anchor>("to"),
            brief::<Light>("light"),
            brief::<Camera>("camera"),
            brief::<Effect>("effect"),
            brief::<Stroke>("stroke"),
            brief::<Physics>("physics.set"),
            list::<Blob>("shape", true, |_| true).replace("\n", "\n  ").trim_end().replacen("", "blob.shapes, \"shape\" is one of\n  ", 1) + "\n",
            look::names(look::MATERIALS),
            look::names(look::ENVIRONMENTS),
            velune_texture::NAMES.join(" "),
            pieces::names(),
            TOPICS.join(", ")
        ),
        "commands" => format!("{}{}", list::<Command>("cmd", false, |_| true), fields::<Anchor>("Anchor")),
        "generators" => format!(
            "{}Volumes for blob.shapes:\n{}",
            list::<Op>("op", false, |n| GENERATORS.contains(&n) && n != "stored"),
            list::<Blob>("shape", false, |_| true)
        ),
        "modifiers" => format!("{}{}", list::<Op>("op", false, |n| !GENERATORS.contains(&n)), fields::<Stroke>("Stroke")),
        "animation" => format!("{ANIMATION}{}", list::<Command>("cmd", false, |n| ["animate", "motion", "pose", "set_timeline", "rig"].contains(&n))),
        "physics" => format!("{PHYSICS}{}{}", list::<Command>("cmd", false, |n| ["physics", "freeze"].contains(&n)), fields::<Physics>("Physics (the \"set\" of the command)")),
        "effects" => format!("{EFFECTS}{}", fields::<Effect>("Effect")),
        "select" => format!("{}{SELECT}", fields::<Select>("Select")),
        "looks" => format!(
            "{LOOKS}Material presets: {}\nLight presets: {}\n{}{}{}{}",
            look::names(look::MATERIALS),
            look::names(look::ENVIRONMENTS),
            fields::<Material>("Material"),
            fields::<Light>("Light"),
            fields::<Camera>("Camera"),
            fields::<Environment>("Environment")
        ),
        _ => {
            let one = list::<Command>("cmd", false, |n| n == name) + &list::<Op>("op", false, |n| n == name);
            let extra = match name {
                "blob" => list::<Blob>("shape", false, |_| true),
                "sculpt" => fields::<Stroke>("Stroke"),
                "place" => fields::<Anchor>("Anchor"),
                "physics" => fields::<Physics>("Physics"),
                _ => String::new(),
            };
            return Some(one + &extra).filter(|s| !s.is_empty());
        }
    })
}

const SELECT: &str = r#"Examples
  {"side":"top"}                          the top face(s)
  {"tag":"extrude1.cap"}                  faces a step named; tags survive upstream edits, indices do not
  {"side":"top","rim":true}               outline of the top, e.g. to bevel it
  {"along":[0,0,1]}                       all vertical edges
  {"sharper_than":30}                     all hard edges
  {"normal":[1,0,0],"within":[[0,-1,0],[2,1,0.5]]}  low faces looking right
"#;

const LOOKS: &str = r##"Making it look good
- Start with a light preset: {"cmd":"set_environment","set":{"preset":"golden_hour"}}. product for objects, interior for rooms.
- Use material presets by name; change one thing where needed: {"cmd":"set_material","id":"red_wall","set":{"preset":"brick","color":"#a03028"}}.
- Three to five materials that belong together beat ten loud ones. One accent colour.
- Nothing real has razor edges: end hard-surface recipes with bevel {"select":{"sharper_than":30},"width":small,"segments":2}.
- Build in layers: big shapes, then medium (panels, frames, trims), then small (handles, bolts, seams). Detail where people look.
- Vary repeated things: scatter with scale [0.8,1.2], expressions with i, two similar trees instead of one.
- Real sizes in metres. A door is 2 x 0.9, a chair seat 0.45 high, a brick wall 0.2 thick.
- A camera at eye height (1.6), fov 30-45, slightly off-axis, aperture 0.5 for a photo feel. Warm lamps (point, "#ffb765") against a cool sky.
"##;

const START: &str = r##"Velune in one minute
Metres, Z up, front is -Y, degrees. Shapes are centred on their origin. Colours are "#rrggbb".
An object is a recipe of steps that stay editable. Steps tag the faces they make ("extrude1.cap") so later steps can find them.
Any number can be "=expression" over parameters. In lists, {"for":"i","count":24,"value":["=cos(i*15)","=sin(i*15)"]} makes 24 entries.

Work like this
1. scene (what exists), then apply [commands]: one undoable transaction, all or nothing. It answers with sizes and problems.
2. render and look (a draft, at once; quality:"high" shows materials and light). 3. validate. 4. Fix the wrong step with update_node instead of adding corrections.
Prefer few apply calls with many commands. Material and light presets work by name, no set-up needed.

{"label":"Table","commands":[
 {"cmd":"set_environment","set":{"preset":"interior"}},
 {"cmd":"set_param","name":"h","value":0.72},
 {"cmd":"add_object","id":"top","material":"oak","position":[0,0,"=h"],"nodes":[
   {"op":"box","size":[1.6,0.8,0.04]},
   {"op":"bevel","select":{"along":[0,0,1]},"width":0.05,"segments":5},
   {"op":"bevel","select":{"side":"top","rim":true},"width":0.006,"segments":2}]},
 {"cmd":"repeat","for":"i","count":4,"commands":[
   {"cmd":"add_object","id":"leg_{i}","parent":"top","material":"black_metal","nodes":[
     {"op":"cylinder","radius":0.015,"top_radius":0.025,"height":"=h-0.02"}]},
   {"cmd":"place","id":"leg_{i}","at":"top","to":{"object":"top","at":"bottom"},"offset":["=0.7*(1-2*(i%2))","=0.3*(1-2*floor(i/2))",0]}]}]}

Library: {"cmd":"add_piece","piece":"sofa","position":[0,1,0]} adds a finished piece (list below); the quick way to furnish and fill a scene.
Use it for what is around, and model yourself what matters most. set_material changes its colours.

Cutting: "nodes":[{"id":"body","op":"box","size":[1,1,1]},{"id":"hole","op":"cylinder","radius":0.2,"height":2},
          {"op":"boolean","mode":"difference","inputs":["body","hole"]}]
Live reference to another object's shape: {"op":"object","object":"cutter"} (hide the original with visible:false).
place attaches: the part follows when the thing below it changes. Organic: blob, or a coarse cage + subdivide, or sculpt.
Group parts of one thing and name objects for the person who takes over. A person may edit, lock or undo anything:
if apply says something changed, call scene and adapt. For attractive results read guide topic looks once.

Moving: {"cmd":"motion","ids":["fan"],"motion":"spin"} (spin float swing pulse pop drop slide type orbit), or keys on any value:
{"cmd":"animate","target":"lid.rotation.x","keys":[[0,0],[1,-70],[2,-70],[2.6,0,"bounce"]]}. Before a character, a machine or a film read guide topic animation.
Physics: {"cmd":"physics","ids":["ball"],"set":{"body":"solid"}} (solid cloth liquid; "breaks":0.3 shatters it,
"pour":5 makes a tap), then render with "times". Guide topic physics.
Effects: {"cmd":"add_piece","piece":"campfire"}, or fire smoke steam explosion sparks fireworks rain snow dust confetti; also as kind "effect". Guide topic effects.
Clay: {"op":"sculpt","strokes":[{"brush":"grab","center":[0,0,1],"radius":0.4,"offset":[0,0,0.2],"detail":0.06}]} pulls any shape, however coarse.
"##;

const PHYSICS: &str = r##"Physics
Give things a body and look at later times; every visible mesh is an obstacle by itself, and z = 0 is ground if nothing else is there.
{"commands":[{"cmd":"physics","ids":["ball"],"set":{"body":"solid","bounce":0.7}},
             {"cmd":"physics","ids":["sheet"],"set":{"body":"cloth","pin":"corners"}},
             {"cmd":"physics","ids":["juice"],"set":{"body":"liquid","viscosity":0.1}}]}
Then render with "times":[0,0.5,1,2,4]. inspect and measure take "time", too. The timeline becomes 5 s long; set_timeline changes that.

- solid: balls, crates, furniture. A group falls in one piece with everything in it. Keep them a little apart at the start: things that overlap burst apart.
- breaks: metres of fall that shatter it, or a hit as hard: {"body":"solid","breaks":0.3} for a glass or a mug, 3 for a brick. Give density, too (glass 2.5).
  With "body":"fixed" it stays until something hits it: a window, a wall. Closed solids and groups of them. detail 2 makes more shards. What is in it spills.
- An effect of kind explosion throws, and breaks, what is around it, as far as its size.
- cloth: a plane is enough, it gets its folds by itself. Tablecloth: a plane above the table. Flag: a plane turned upright, pin left, and set_environment wind.
  Clothes: a tube or shell around a body without touching it. They follow a character bent by joints.
- liquid: starts as the shape of the object: a cylinder inside a glass, a box in a tub, a tall thin cylinder of honey above bread. Glass and tub
  need a real hollow (boolean or revolve). Use the materials water, honey, oil, milk, lava. Solids below density 1 float in it.
- pour makes the shape of a liquid a tap: {"body":"liquid","pour":5,"velocity":[0,0,-1.5]} on a small cylinder at the end of a pipe or hose. It follows its keys.
- Liquids and cloth meet: a sheet held by its corners catches water, sags, gets dark and heavy, and drips. Leather (stiffness 1) stays dry and holds it.
- start lets something go later; until then it stays or follows its keys and takes that speed along: a thrown ball, a trap door.
- Keys move obstacles: tilt a jug (parent the liquid to nothing), swing a bat, turn a mixer.
- freeze keeps a moment as ordinary objects: drape a cloth, freeze it, delete nothing else. The way to natural folds and piles in still pictures.
- A run is worked out once, in a second or a few; liquids take longest. detail 0.5 for a quick look.

"##;

const EFFECTS: &str = r##"Effects
{"cmd":"add_object","id":"fire","kind":"effect","position":[0,0,0.1],"effect":{"effect":"fire","size":[0.5,0.5,0.9]}}, or by name from the library:
{"cmd":"add_piece","piece":"campfire"}. The position is where it starts (fire, smoke, steam, sparks) or where it lands (rain, snow, confetti).
- They cost no computing and no baking. Without a timeline they simply go on; with one they follow its time: render with "times".
- Fire, explosions and fireworks give light by themselves. They look best at dusk or night: set_environment preset night or sunset.
- place puts them on things: {"cmd":"place","id":"steam","to":{"object":"cup","at":"top"}}. Parent them to what moves: a torch, an exhaust pipe; smoke stays behind.
- Weather is a box: make it as large as what the camera sees, not more. Its bottom is the ground. It lands on roofs and keeps out of rooms.
- set_environment wind blows on all of it: [2,0,0] is a breeze.
- An explosion happens once at `start`. For a still picture without a timeline it is shown at its best moment.
- Switch off slowly: animate fire.amount from 1 to 0. Grow: animate fire.size. visible hides at once.
- In .mp4 they are there, in .glb not.

"##;

const ANIMATION: &str = r##"Animation
Everything that has a value can move: places, light, colours, lenses, haze, text, parameters of any step. The resting scene stays as it
is; tracks only change it over time. Times are seconds, the timeline grows with the keys and loops unless told otherwise.

Pick the shortest way
- motion for the usual things; stagger lets many objects follow each other: {"cmd":"motion","ids":["b1","b2","b3"],"motion":"pop","stagger":0.1}
- animate with keys: {"cmd":"animate","target":"car.position.x","keys":[[0,-5],[3,5]]}. ease (third entry) says how it arrives.
  smooth flows through all keys, so a path needs only its turning points. Cuts of a camera use hold.
- animate with a formula of t (degrees): {"target":"lamp.intensity","value":"=20+4*sin(t*720)*sin(t*190)"}
- a parameter as a lever: {"target":"param:open","keys":[[0,0],[1,90]]} moves every number that uses =open. =t works in any number, too.
- pose: go to a time, move things with the ordinary commands, and the change is recorded as keys.

Cheap and dear: moving, turning, scaling, bones, light and materials cost nothing to play. Changing a step of a recipe (size, text, blob)
computes new geometry for every frame: fine for a few small objects, not for a terrain. Prefer scale over size, reveal over new text.

Parts that hang together: parent them (wheel to car, hand to arm) and turn the parent. An object turns about its own origin; for a hinge
put it in a group that stands on the hinge, and animate the group.

Characters
 1. Model the body as one mesh in a relaxed pose with arms away from the body (blob is good), about 5000-20000 faces.
 2. Joints are groups at the places where it bends, each parented to the one before: hips > spine > chest > neck > head,
    chest > upper_arm_l > lower_arm_l > hand_l, hips > upper_leg_l > lower_leg_l > foot_l. Positions are relative to the parent.
 3. {"cmd":"rig","id":"body","bones":["hips","spine",…]}. Weights are computed. Hard things (hat, sword, eyes) are parented to a joint.
 4. Animate rotations of joints. Walk, 1 s, repeat:true: upper legs about x [[0,25],[0.5,-25],[1,25]], the other side opposite; lower legs bend only
    one way while the leg swings forward; arms against the legs, smaller; hips.position.z twice per step by 0.02-0.04; then move the group
    around everything forward by the length of the steps, so that feet do not slide.

Making it feel right
- Anticipation, action, settling: a little back before a jump, squash 10 % on landing, overshoot with back.
- Nothing starts all at once: offset parts by 0.05-0.15 s. Big things move slowly, small things quickly.
- One thing moves at a time where people look; hold still for half a second at the end.
- Camera: one slow move (motion orbit, or two position keys and look_at on the subject) beats many cuts. Animate focus for depth.

Check it: render with "times":[0,0.4,0.8,1.2] shows the moments side by side; inspect, measure and validate take "time".
Deliver: file export to .glb keeps movement and bones for games and the web; to .mp4 gives a video with everything (camera, width, height, fps).

"##;
