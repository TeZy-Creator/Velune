# Velune

3D modeling and animation where people and AI agents work on the same project, with the same tools, at the same time.

> **Early beta (0.4.0).** Called FORMA until 0.3.0; `.forma` projects still open. It works and is tested, but expect rough edges, and changes to the file format between versions.
> Built and tested on Windows only; macOS and Linux have not been compiled yet. The installer is not signed.
> [Léeme en español](README.es.md)

![A café modeled by an agent](docs/cafe.png)

![Four moments of an animated scene: bones, text, light and camera](docs/walker.png)

- **Recipes, not dead meshes.** Every object is a graph of steps (primitives, sweeps, blobs, booleans, bevels, sculpting,
  scatter…) that stay editable. Numbers can be expressions over named parameters.
- **Everything moves.** Keys or formulas on any value: places, light, colours, lenses, text, parameters. Bones without weight
  painting, ready-made motions, a timeline that records what you do. Export as video (MP4) or animated GLB.
- **Agents use MCP.** Nine tools; all changes go through one atomic `apply`. Agents pick geometry by meaning
  (`"tag": "extrude1.cap"`, `"side": "top"`), measure it, validate it and look at pictures: a draft within milliseconds, or materials, light and shadows from the graphics card.
- **People stay in charge.** Let agents act freely, ask before deleting, ask before everything, or only look. Lock objects,
  preview proposals in the viewport, undo anything. Agents cannot overwrite an edit they have not seen.
- **Open formats.** Import glTF, GLB, OBJ, STL. Export GLB, OBJ, STL, MP4. Projects are JSON, with history.

## Build

Needs Rust 1.99+ and, for the viewport, `rustup target add wasm32-unknown-unknown` and
`cargo install wasm-bindgen-cli --version 0.2.131`. Linux also needs the
[Tauri system packages](https://v2.tauri.app/start/prerequisites/).

```sh
bash scripts/build-viewport.sh       # once, and after changes to velune-render
cargo run --release -p velune-app     # desktop app; add a .velune file to open it
cargo test --workspace
```

Try `examples/walker.velune` (animated), `examples/cafe.velune` and `examples/lighthouse.velune`. Installer: `cd crates/velune-app && npx @tauri-apps/cli@2 build`.

## Connect an agent

```sh
claude mcp add velune -- /path/to/velune mcp
```

With the app open, the agent works in your window. Without it, the agent works alone (rendering included) and can save a
project for you to open. `velune serve` runs without a window and offers the UI to a browser on the same machine.

## Controls

| | |
|---|---|
| Orbit, pan, zoom | right or middle drag, with Shift, wheel |
| Add or do anything | Ctrl K or Space |
| Object, face, edge, vertex | 1 2 3 4 |
| Select, move, rotate, scale, push, sculpt | Q W E R T B |
| Frame, views | F, 0 7 8 9 |
| Snap while dragging | Ctrl |
| Timeline, play, set key, frame back and forward | A, P, K, `,` and `.` |

While the timeline is open, every change of a value is recorded at its time.

Drag a label to change its number. Click a mark in the history bar to go back to it.

## Speed

Milliseconds an agent waits, on a 4-core desktop from 2015 with Windows. Both programs ran the same parts over MCP, each run in a fresh
process, median of 9. [Sculta](https://github.com/wrong-nebula/sculta) 0.5.1 is the official Windows binary; it is a headless modeler for agents.

| | Velune 0.3.0 | **0.4.0** | Sculta |
|---|--:|--:|--:|
| Start until ready | 21 | 12.6 | **9.9** |
| From nothing to a GLB file | 33 | 16.8 | **15.8** |
| First picture, 4 views | 798 | **3.8** | 5.1 |
| 100 holes in a plate | 107 | **10** | 80 |
| 30 holes cut one after the other | 43 | **5** | 85 |
| Ball minus ball, 4,600 faces each | 36 | **27.9** | 28.5 |
| Remeshing a ball | 17 | **15** | 577 |
| 200 separate bevelled parts | 24 | **17** | 34 |
| Changing one of 200 parts | 1.6 | **0.8** | 0.9 |
| Exporting all of it as GLB | 28 | **17** | 147 |

Differences of less than a tenth are noise. The first picture is a draft since 0.4.0; one with materials and shadows takes about a second the
first time and 25 ms after that. Sculta checks for crossing parts after every change, which costs it time; here that is `validate`. Its guide
for agents is shorter (2 kB instead of 8). More cases: `cargo run --release -p velune-core --example perf`.

## Not there yet

No sound in videos, no physics or inverse kinematics, no UV editing, no STEP. Importing a GLB drops its textures and animations.
Animated GLB holds movement and bones, not changing colours, light or text (video does).

How it works and why: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), as you prefer.

Text uses Roboto Bold (Apache-2.0). Booleans use manifold-rust (Apache-2.0). Video uses OpenH264 (BSD-2-Clause), built from
source: H.264 is patented in some countries, so check that before you sell Velune itself.
