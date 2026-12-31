# Velune architecture

## Idea

People and agents edit the same document through the same commands. An object's geometry is never a dead mesh:
it is a **recipe**, a graph of steps that stay editable. Extruding a face with the mouse and an agent calling
`extrude` add the same kind of step. That replaces Blender's modes, modifiers and geometry nodes by one concept.

```
 person ── UI (ui/, wgpu in WASM) ── HTTP, human token ─┐
                                                        ├─ Session ── Document ── Evaluator ── Mesh
 agent ─── MCP (stdio or HTTP) ───── agent token ───────┘     │
                                                              └ undo, approvals, locks, conflicts, files
```

| Crate | Job |
|---|---|
| `velune-core` | Document, commands, session, geometry, inspection, formats. No I/O besides files, no GPU |
| `velune-texture` | Computes the built-in surface textures; no dependencies |
| `velune-render` | One wgpu renderer: headless for agents (PNG), WASM for the viewport |
| `velune-app` | The `velune` binary: Tauri window, HTTP server, MCP server |
| `ui/` | Plain HTML/CSS/JS, embedded in the binary. `ui/pkg` is built from `velune-render` |

## Decisions

**Polygon mesh of our own, Manifold for solids.** Modeling needs n-gons, quads and per-face tags; no Rust kernel
offers that. Booleans, hulls, simplification, gaps and self-intersection tests come from `manifold-rust`, a pure Rust
port of Manifold: guaranteed closed output, no C++ toolchain, Apache-2.0. Looked at and not used: `csgrs` (BSP trees, no
robustness guarantee), `boolmesh` (booleans only), `truck` and OpenCASCADE bindings (B-rep: right for STEP and
exact fillets, wrong for organic shapes, and a heavy C++ build).

**Tags instead of indices.** Face indices change whenever an earlier step changes (the topological naming problem).
Every step tags the faces it creates (`extrude1.cap`), tags survive all later steps, and `select` finds geometry by
tag, side, normal, angle or position. Indices work but are the last resort.

**Textures without UVs.** Agents cannot unwrap a model and people do not like to. Materials name one of the built-in
tileable textures (`velune-texture`, computed, not shipped as files) or a picture. They are projected from three sides in
object space and keep their size in metres. GLB export writes the same projection as ordinary UVs and pictures.

**Attachments instead of coordinates.** `place` stores "the bottom of the lid stays on the top of the box". The position is
computed on every evaluation, so assemblies survive changes of size.

**Presets by name.** `"material": "oak"` or `{"preset": "sunset"}` need no preparation (`look.rs`). Good defaults decide
how most results look, whoever makes them.

**wgpu inside the webview.** A native wgpu surface under a transparent webview flickers on Linux
(tauri#9220, closed as not fixable). The same renderer compiled to WASM draws into a canvas on every platform, with
WebGPU or WebGL2, and native code uses it headless.

**The UI talks HTTP, also inside Tauri.** One protocol for desktop, browser and tests. The server listens on
loopback only and checks the Host header. The person's token is random per start and only in the window's URL
fragment; agents get a different token, so they cannot approve their own proposals or change the policy. This stops
agents that use Velune's interface, not malware running as the same user.

**Few general tools.** Agents get nine MCP tools; all changes go through `apply` with a list of commands. The
reference they read (`guide`) is generated from the Rust types.

## Life of a change

0. The commands run once on a throw-away copy without the session lock. That fills the evaluation cache on all cores, so the
   steps below are quick and nobody waits for somebody else's heavy geometry.
1. `apply` runs all commands on a copy of the document.
2. Agents only: refuse if an object is locked, or was changed by someone else since the agent last called `scene`.
3. Evaluate every mesh. A broken recipe rejects the whole transaction.
4. The policy may turn it into a proposal, which a person sees in the viewport and approves or rejects.
5. The copy becomes the document, the old one goes on the undo stack. Objects are shared, so this is cheap.
6. The answer reports size, volume and problems of everything touched.

Evaluation is cached by content (operation, parameters, inputs), so undo and previews are instant.

## Speed

Measure before and after: `cargo run --release -p velune-core --example perf`.

- **No hashing for topology.** `Mesh::edges` gathers edges by their smaller vertex in linear time. Triangles and quads live inside
  the face (`SmallVec`), so copying a mesh does not visit the heap for every face.
- **Clean is remembered.** The exact boolean engine needs surfaces that do not cross themselves. The library can prove that with exact
  arithmetic, which takes far longer than the cut. `Mesh.clean` records what follows from how a mesh was made, `geom/contact.rs` proves the rest
  in floating point with a margin; only what stays in doubt gets the exact test. `quick_contact_proof_is_never_wrong` guards this.
- **Cuts after cuts are one cut.** A chain of differences is handed over at once, tools that keep clear of each other as one solid.
  Not when a later step picks faces by number, because their order may differ.
- **Drilling is not a boolean.** A tool that passes through flat faces without touching an edge leaves a ring of points on each face and
  nothing else changes. `geom/drill.rs` builds that directly, or gives up when anything is close to a corner, an edge or a plane, and
  the library decides. `drilling_equals_the_general_boolean` compares both.
- **Two surfaces that cross change only near the line where they meet.** `geom/cross.rs` finds the faces near it with a grid, cuts those, and
  keeps or drops the rest whole. Coordinates become whole numbers of 40 bits for every yes-or-no question, so the answers are exact; a
  zero is decided as if the second solid were moved by next to nothing. Faces lying on each other, slivers and spikes go to the library.
  `crossing_equals_the_general_boolean` compares both.
- **Around the import of the library.** Clean meshes are handed over as its finished data structure, because its import looks for flaws they
  cannot have. This uses public but unstable parts of `manifold-rust`, so check `combine.rs` when updating it.
- **Pictures without a graphics card.** Agents get a draft from `velune-app/draft.rs` unless they ask for more: a software renderer with plain
  colours, light from above and outlines. A graphics card needs most of a second before its first picture. It starts while the agent thinks.
- **Starting.** Agents start the program for every session. Libraries for windows and graphics are loaded when first used (`build.rs`;
  not the one for the network, which crashes that way), and the server practises on a small part while the agent reads the list of tools.
- **Only what changed.** The UI names the revision it knows and gets the objects that differ. Documents share untouched objects, so comparing two ends at the pointer. Recipes without references are found
  again by the address of their object. Volume, closedness and problems are kept per mesh. Baking looks at still objects once.
- **All cores, for large work only.** `mesh::each` goes parallel from 8192 faces; below that, waking threads takes longer than the work.
- **Film.** Every core compresses its own stretch of the video, and the pictures are drawn in the order in which the cores need them (`video.rs`).
  `Headless::film` lets the graphics card draw two pictures ahead. The encoder needs `nasm` at build time for its fast parts.
- **Opening the window.** While Windows makes the window, the shapes and textures of the project are worked out (`App::prepare`). The page wakes the
  graphics card first (`early.js`), then loads scripts, project and meshes side by side. Scripts live below an address made from their content
  (`/v/…`), so the window keeps them compiled.
- **Contact.** `validate` looks at objects on all cores and, for each pair, only at the faces near the other one.
- **Measuring.** `--profile quick` builds something close to a release in a fraction of the time.
- **Fewer and shorter answers.** `apply` can return the picture too. Long lists give agents short lines, because reading is what they wait for.

## Animation

**A moment is a document.** The timeline holds tracks: a target (`lamp.position.z`, `sign/text1.reveal`, `material:glow.color`,
`environment:sun_elevation`, `param:open`) with keys, or a formula of `t`. `anim::at(doc, t)` writes the values of that time into a copy and
drops the tracks. Rendering, measuring, validating and exporting take that copy and need not know about time. The resting scene is never touched.

**Baked playback.** `view::bake` samples the timeline on all cores and keeps only what changes: matrices as `f32` channels, light, lens,
material and sky values as lists, geometry by content key. Objects whose recipe cannot depend on time are evaluated once
(`anim::moving_shapes`). The renderer plays the result (`velune-render/clip.rs`) without requests, geometry or parsing, and blends matrices
between samples, so 30 fps data looks smooth on a 144 Hz screen. The video export plays the same clip.

**Bones without painting.** `rig` stores where each joint stood in the space of the mesh. Weights follow from the distance to the bones,
four per vertex, and travel at the end of the mesh bytes (8 bytes per vertex: 4 joints, 4 shares of 255). The vertex shader
bends the mesh; picking and outlines repeat it on the CPU when somebody clicks. Pipelines for bones are only built when needed.

**Physics is a run beside the document.** `sim::of(doc)` computes the whole timeline once and keeps the last three runs by a fingerprint of all that counts
(shapes, places, keys, gravity, not looks). A moment of the document only points to the run and a time; `Pass::world` and `Pass::object` ask it
first. So pictures, measuring, baking and export need not know about physics, and the resting scene is never touched. `freeze` turns a moment into ordinary objects.

- *Solids* are Rapier's work. Balls stay balls, convex things become hulls, others are cut into cells whose hulls fit them, and those that are still
  hollow once more (`convex`; 5 to 40 ms per shape, where the usual decomposition took 60 to 900). Groups fall in one piece.
- *Breaking* costs nothing until it happens. After each step the hits on brittle things are looked at: the speed at which the surfaces met, weighed by
  the masses, so what only lies on something never breaks it. Then `sim/shatter.rs` cuts the geometry into the cells around random points, small ones
  near the hit (12 ms for a vase), and each shard becomes a body. To the renderer they are one mesh whose bones are the shards: sent once, moved by
  the graphics card, like a character. What hit it flies on with all but the speed that breaking took.
- *Cloth and liquids* are our own particles (`sim/particles.rs`, position based). Rapier 0.36 has cloth, too, but took 7 to 65 s for 3 s of a
  tablecloth and stretched it to more than twice its length; ours takes one second for five and stays within a few per cent.
- Particles find walls by the side they came from, so open sheets and thin glass hold water. A particle remembers what is near, takes it along with the
  wall, and asks again only after it has moved over it or another wall has come close. Who goes further than its nearest wall is away (one in 250)
  casts a ray, too, so nothing gets out through a corner (`stop`). Eight neighbours
  are computed at once, on processors with AVX2 in one go; both ways give the same bits.
- Steps are as long as the fastest neighbours allow, but a few drops count only half: they must not make a whole pool take tiny steps. When particles
  only tremble any more, the liquid comes to rest, and costs nothing until something moves in it.
- *Cloth and liquids meet* where a particle is close to a triangle (`Cloth::near`): the cloth moves first, the liquid is kept on its side of it and
  pushes back in the next step, evened out over a few and limited, or cloth a hundred times lighter would tear about. Touched cloth gets wet: heavier,
  it clings, and lets some water through. How wet travels to the shader in the place of bone weights, so dry cloth pays nothing.
- *A tap* is a cross-section of its shape that lets out a layer of particles each time the stream has come far enough.
- A liquid's surface is meshed for each moment on demand, every separate drop on a grid of its own.
- Results do not depend on the number of cores: each round reads the old values and writes new ones.

**Liquids are drawn after everything solid,** with a copy of that picture behind them: bent by the surface, tinted by the way through (`transmission`). Scenes
without liquids pay nothing. The lowest quality draws them as plain glass.

**Effects are formulas of the time.** Fire, smoke, rain and the rest are objects of the kind `effect` that only hold a few numbers. `velune-render/effects.rs` works out
where each particle is from its number and the time, so any moment can be drawn in any order, nothing is simulated or baked, and pictures, playback and
video agree. The CPU places the particles and sorts them; one draw call shows them all, as quads that `vs_effect` and `speck` in `shader.wgsl` turn into flames,
clouds, streaks, dots and paper. Colour is premultiplied: light has no alpha, smoke has. Up to 40 earlier places of a moving source (`TRAIL`) let its smoke stay
behind. Rain asks once for each hand's breadth of ground how far it falls (`Roofs`). Fires add point lights without shadows. At rest the UI only moves the clock.

**Clay.** A stroke with `detail` splits long edges under the brush and joins short ones, so a box with six faces can be sculpted. The evaluator goes on from
the longest part of a list of strokes that it knows, so a new stroke costs only itself.

**Recording.** `pose` runs ordinary commands on the moment `t`, compares, and writes what changed as keys. The UI wraps edits in it while
the timeline is open, so people and agents record the same way.

`/clip`: `u32` length, JSON header padded to 4 bytes, then 16 `f32` per frame, channel after channel.

## Project file

`.velune` (before 0.4.0 `.forma`, which still opens) is JSON: `document`, the `meshes` that imports and bakes stored, `base` and `history` (the commands of every
transaction with their author). Opening a project replays the history; if the result equals the saved document, undo
reaches back to the beginning. If it does not, the history is dropped and the document is used as saved.

## Mesh bytes (`/meshes`, core to renderer, each after its length)

Little endian. `u32` magic `FRM4`, then vertex, index, group and edge count and flags (1: indices are `u16`, padded to 4 bytes; 2: a liquid, without face
ids and original vertices); then

- vertices `f32 pos[3], i16 normal[2]` (octahedral), 16 bytes, shared between triangles where the shading is smooth
- indices `u32`, then one `u32` face id per triangle (only for picking)
- groups `u32 first_index, index_count, material_slot`
- for each vertex the `u32` index of the original vertex it stands for
- edges `u32 a, b` between vertices of this list; lines are only made for the GPU when something shows them
- with a rig: for each vertex `u8 bone[4], share[4]`

## Adding an operation

Add a variant with doc comments to `Op` (`op.rs`), implement it in `geom/`, add a test. The agent reference, the
validation of parameters and the form in the UI follow from the type. Generators are also listed in
`reference::GENERATORS`.

## Adding a piece to the library

A piece is a list of ordinary `add_object` fields in `crates/velune-core/src/pieces.json`, with its materials and, in `then`, commands to run
afterwards (binding joints, say). It stands on the origin, faces -Y and has its real size. `add_piece` builds it in an empty document and copies
the objects over under new ids. Its picture is `ui/pieces/<id>.webp`, 168 × 168 on `#2d2f33`. `tests/library.rs` checks all of them.

## The UI in another language

`ui/es.js` maps the English text to the Spanish one, `{}` being names and numbers. `h()` in `state.js` looks up every text it puts on the page,
so only composed texts need `` t`…` ``. What has no entry shows in English; messages of refused commands are not translated.

## Known limits

- No UV editing. glTF import keeps materials and drops textures, animations and skins.
- Animated geometry (steps that change) is computed for every frame; baking stops at 6 million different vertices.
- GLB holds movement and bones, not changing colours, light or recipes. Video has no sound.
- No inverse kinematics: feet are kept on the ground by the keys.
- Physics: cloth and liquids do not touch each other, nothing breaks or tears, obstacles bent by joints are stiff between the joints, and
  obstacles that change their recipe keep their first shape. Runs end after 120 s.
- Effects: particles pass through things, except rain, snow and confetti, which land on what does not move while the timeline runs. They cast no shadows, and
  depth of field blurs them like what is behind them. Not in GLB.
- No B-rep, so no STEP.
- Shadows come from one sun and two spots; point lights cast none.
