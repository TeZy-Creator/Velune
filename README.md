# Velune

3D modeling and animation where people and AI agents work on the same project, with the same tools, at the same time.

> **Early beta (0.3.0).** It works and is tested, but expect rough edges, and changes to the file format between versions.
> Built and tested on Windows only; macOS and Linux have not been compiled yet. The installer is not signed.
> [Léeme en español](README.es.md)

![A café modeled by an agent](docs/cafe.png)

![Four moments of an animated scene: bones, text, light and camera](docs/walker.png)

- **Recipes, not dead meshes.** Every object is a graph of steps (primitives, sweeps, blobs, booleans, bevels, sculpting,
  scatter…) that stay editable. Numbers can be expressions over named parameters.
- **Everything moves.** Keys or formulas on any value: places, light, colours, lenses, text, parameters. Bones without weight
  painting, ready-made motions, a timeline that records what you do. Export as video (MP4) or animated GLB.
- **Agents use MCP.** Nine tools; all changes go through one atomic `apply`. Agents pick geometry by meaning
  (`"tag": "extrude1.cap"`, `"side": "top"`), measure it, validate it and look at rendered pictures.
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

Milliseconds on a 4-core desktop from 2015 (`cargo run --release -p velune-core --example perf`):

| | 0.2.0 | 0.3.0 |
|---|--:|--:|
| 30 holes cut one after the other | 3977 | 43 |
| 100 holes in a plate | 255 | 111 |
| Organic shape of 8 volumes | 584 | 47 |
| Sculpting, 50 strokes on 131,000 faces | 468 | 55 |
| A mesh of 131,000 faces for the screen | 319 | 39 |
| Checking a scene of 1000 objects | 945 | 13 |
| Moving one of 1000 objects | 13 | 2 |
| Preparing 4 s of animation, 1000 objects | 286 | 37 |

## Not there yet

No sound in videos, no physics or inverse kinematics, no UV editing, no STEP. Importing a GLB drops its textures and animations.
Animated GLB holds movement and bones, not changing colours, light or text (video does).

How it works and why: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), as you prefer.

Text uses Roboto Bold (Apache-2.0). Booleans use manifold-rust (Apache-2.0). Video uses OpenH264 (BSD-2-Clause), built from
source: H.264 is patented in some countries, so check that before you sell Velune itself.
