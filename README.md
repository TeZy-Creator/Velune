# Velune

**3D modeling and animation where people and AI agents work on the same project, with the same tools, at the same time.**

[Léeme en español](README.es.md) · [Download for Windows](https://github.com/TeZy-Creator/Velune/releases) · [How it works](docs/ARCHITECTURE.md)

![A film camera, modeled and rendered in Velune](docs/camera.jpg)

> **Early beta (0.8.0).** Called FORMA until 0.3.0; `.forma` projects still open. It works and is tested, but expect rough edges, and changes to
> the file format between versions. Built and tested on Windows only; macOS and Linux have not been compiled yet. The installer is not signed.

## What it makes

An AI agent made these with Velune's own commands. The pictures come straight out of the program, without editing or path tracing, and every
project is in [`examples`](examples) to open, take apart and change.

![A planetary gearbox running](docs/gears.webp)

*Planetary gearbox with involute teeth (18, 15 and 48), bearings and 36 drilled holes, turning at the right ratios. [Video](docs/gears.mp4)*

| | |
|---|---|
| ![Living room](docs/room.jpg) | ![Café](docs/cafe.jpg) |
| *Living room, about 160 objects* | *Café* |
| ![Camera from above](docs/camera2.jpg) | ![Café at night](docs/cafe-night.jpg) |
| *Leather, knurled dials, engraved numbers* | *The same café with another light preset* |

![A campfire by night: flames, sparks and smoke light a tent, a dog and a person](docs/campfire.webp)

*The fire lights what is around it and the wind takes the smoke. [Video](docs/campfire.mp4)*

![A tap pours on a sheet that sags and drips into a basin, and a ball breaks a flower pot](docs/courtyard.webp)

*The tap, the wet sheet, the basin and the pot work it out among themselves. [Video](docs/courtyard.mp4)*

![A village with houses, trees, a car, people and animals](docs/village.jpg)

*Made only of pieces from the library, all editable*

![Honey runs over pancakes, then berries fall on them](docs/breakfast.webp)

*Honey, butter and berries fall by themselves; the tablecloth got its folds the same way. [Video](docs/breakfast.mp4)*

![A wave in a glass tank lifts a ball and a wooden block](docs/tank.jpg)

*Water bends what is behind it, takes its colour with depth, and carries what is light*

![Fire, explosion, fireworks, rain, snow, smoke, sparks, steam and confetti](docs/effects.jpg)

*Ten effects, each a single object*

![Four moments of an animated scene: bones, text, light and camera](docs/walker.jpg)

On a desktop from 2015, computing the geometry of the camera takes 0.08 s, of the living room 0.04 s and of the gearbox 0.8 s. A full quality
picture of 800 × 600 takes about 0.03 s once the graphics card is warm, and a film of 3 seconds in 720p about one second.

## Why

- **Recipes, not dead meshes.** Every object is a graph of steps (primitives, sweeps, blobs, booleans, bevels, sculpting,
  scatter…) that stay editable. Numbers can be expressions over named parameters.
- **A library to start with.** 61 pieces (furniture, trees, houses, a car, people and animals with joints, effects) and 48 materials. Click one, or drag it
  to where it belongs: a mug onto a table, a picture onto a wall. Agents add them with one command, `add_piece`.
- **Everything moves.** Keys or formulas on any value: places, light, colours, lenses, text, parameters. Bones without weight
  painting, ready-made motions, a timeline that records what you do. Export as video (MP4) or animated GLB.
- **Physics without a degree.** Say what a thing is, solid, cloth or liquid (from water to honey), and press play. Everything visible is an
  obstacle by itself. Keep any moment as an ordinary model: drape a cloth, then go on working with it.
- **Things react.** Pots and windows break where they are hit, and spill what is in them. Taps pour. A sheet catches water, sags, gets dark and heavy, and
  drips. Explosions throw and break what is near. It takes a second or a few, on a computer from 2015.
- **Fire, smoke, rain.** Also steam, sparks, explosions, fireworks, snow, dust and confetti. Place one like any object, and change its size, amount, pace and
  colour. Nothing to simulate or wait for: they run at once, follow the timeline, leave a trail behind what moves, and rain keeps out of the house.
- **Clay.** Pull a shape towards you, push it away, drag, smooth, pinch. Points appear where you work, so any shape will do.
- **Agents use MCP.** Nine tools; all changes go through one atomic `apply`. Agents pick geometry by meaning
  (`"tag": "extrude1.cap"`, `"side": "top"`), measure it, validate it and look at pictures: a draft within milliseconds, or materials,
  light and shadows from the graphics card.
- **People stay in charge.** Let agents act freely, ask before deleting, ask before everything, or only look. Lock objects,
  preview proposals in the viewport, undo anything. Agents cannot overwrite an edit they have not seen.
- **Open formats.** Import glTF, GLB, OBJ, STL. Export GLB, OBJ, STL, MP4. Projects are JSON, with history.

## Compared with Blender and Sculta

They are made for different things. [Blender](https://www.blender.org) is a complete studio for people, with decades of work in it.
[Sculta](https://github.com/wrong-nebula/sculta) is a small headless modeler for agents. Velune sits between them: a window for you, and tools
for the agent, on one project.

| | Velune 0.7.1 | Blender 5 | Sculta 0.5.1 |
|---|---|---|---|
| Made for | people and agents together | people | agents |
| Window with a 3D view | yes | yes, far more complete | no |
| Agents (MCP) | built in | with add-ons | built in |
| Steps stay editable | yes | modifiers and geometry nodes | by running the script again |
| Animation, bones, video | yes, basic | yes, professional | not documented |
| Pictures | real time, with materials and shadows | real time and path tracing (Cycles) | shaded preview |
| Solids, cloth and liquids | yes, simple and quick | yes, professional | no |
| Fire, smoke, rain, explosions | yes, as particles that follow a formula | yes, simulated | no |
| UV editing, compositing | no | yes | UV unwrap only |
| STEP export | no | no | yes |
| Size on disk | 43 MB | [about 950 MB][s] | 8 MB |
| Licence | MIT or Apache-2.0 | GPL | GPL-3.0 |

### Velune and Sculta, same computer

Measured with 0.4.1. Milliseconds an agent waits, on a 4-core desktop from 2015 (i5-6500) with Windows. Both ran the same parts over MCP, each run in a fresh process,
median of 9. Sculta is the official Windows binary.

| | Velune | Sculta |
|---|--:|--:|
| 30 holes cut one after the other | **5** | 83 |
| 100 holes in a plate | **10** | 81 |
| Remeshing a ball | **15** | 553 |
| Ball minus ball, 4,600 faces each | **7** | 28 |
| Exporting 209 parts as GLB | **17** | 146 |
| 200 separate bevelled parts | **17** | 34 |
| First picture, 4 views | **3.8** | 5.1 |
| Changing one of 200 parts | 0.9 | 0.8 |
| From nothing to a GLB file | 16.7 | **14.9** |
| Start until ready | 12.9 | **9.1** |

Sculta checks for crossing parts after every change, which costs it time; in Velune that is a separate step (`validate`). Its guide for agents is
also shorter (2 kB instead of 8).

### Velune and Blender, published numbers

Blender was **not** run for this. These are times other people published, **on other and mostly much faster computers**, so read them as an order of
magnitude and not as a race.

| | Velune, i5-6500 from 2015 | Blender |
|---|--:|---|
| Start, make a small part, write a GLB | **19 ms** | 947 ms and 1,307 ms (5.3; [1][v], [2][s], both measured by Sculta's authors) |
| Start alone, without a window | **13 ms** | 590–830 ms (5.2, Ryzen 7 9800X3D; [3][t]), 1,590 ms (5.2, Ryzen 7 7840HS; [4][e]) |
| Picture of 4 views, 1024 px, already running | **7 ms** draft, 40 ms full | 76–95 ms (5.2, RTX 5070; [3][t]) |
| Ball minus ball, 131,000 faces each | **45 ms** the cut alone, 97 ms with making both balls and the answer to the agent | 112 ms Manifold solver, 584 ms Exact solver (computer not stated; [5][b]) |

So Velune answers an agent much sooner, because it is small and starts at once. Its cuts are fast because they only touch the faces near the line
where two solids meet; where faces lie exactly on each other, Velune hands the cut to the Manifold library, which took 584 ms for these balls. And
Blender does a great deal that Velune does not do at all.

[s]: https://github.com/wrong-nebula/sculta#readme
[v]: https://github.com/wrong-nebula/sculta/blob/main/docs/VERIFICATION_REPORT.md
[t]: https://github.com/B7Kompirine/blender-tether#measured-numbers
[e]: https://eight-engineering-blog.com/p998
[b]: https://projects.blender.org/blender/blender/pulls/148657

## Build

Needs Rust 1.99+ and, for the viewport, `rustup target add wasm32-unknown-unknown` and
`cargo install wasm-bindgen-cli --version 0.2.131`. With [`nasm`](https://www.nasm.us) on the PATH, video is compressed several times faster. Linux also needs the
[Tauri system packages](https://v2.tauri.app/start/prerequisites/).

```sh
bash scripts/build-viewport.sh       # once, and after changes to velune-render
cargo run --release -p velune-app     # desktop app; add a .velune file to open it
cargo test --workspace
```

Try the projects in [`examples`](examples): `gears`, `walker`, `breakfast` and `tank` move. Installer: `cd crates/velune-app && npx @tauri-apps/cli@2 build`.

An empty project offers the library and eight examples. The UI speaks English and Spanish: it follows your system, and the file menu changes it.

Velune works offline. Once a day the window asks GitHub which version is the newest, and says so if there is one; it sends nothing about you or
your project.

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
| Library | L |
| The whole piece, then one part of it | click, click again |
| Object, face, edge, vertex | 1 2 3 4 |
| Select, move, rotate, scale, push, sculpt | Q W E R T B |
| Frame, views | F, 0 7 8 9 |
| Snap while dragging | Ctrl |
| Timeline, play, set key, frame back and forward | A, P, K, `,` and `.` |

While the timeline is open, every change of a value is recorded at its time. While sculpting, Shift smooths and Ctrl turns pulling into pushing.

### How long physics takes

For 5 seconds of movement, on the same i5-6500 from 2015. It is worked out once and then plays at full speed.

| | |
|---|--:|
| 300 boxes falling on a pile | 0.5 s |
| 40 rings, each made of convex parts | 0.7 s |
| 20 vases that break | 0.9 s |
| A tablecloth, 1,100 points | 1.0 s |
| Water in a tub, about 5,000 particles | 1.0 s |
| A tap that fills a tub | 1.3 s |
| A vase of water that falls and breaks | 2.1 s |
| Honey, about 5,000 particles | 2.2 s |
| Water poured on a sheet that sags and drips | 3.6 s |

Drag a label to change its number. Click a mark in the history bar to go back to it.

## Not there yet

No sound in videos, no inverse kinematics, no UV editing, no STEP. Cloth does not tear, shards do not break again,
and rain does not make things wet. Importing a GLB drops its textures and animations.
Smoke and fire do not flow around things. Animated GLB holds movement and bones, not cloth, liquids, shards, effects, changing colours, light or text (video does).

How it works and why: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), as you prefer.

Text uses Roboto Bold (Apache-2.0). Booleans use manifold-rust (Apache-2.0). Falling
solids use Rapier (Apache-2.0). Video uses OpenH264 (BSD-2-Clause), built from
source: H.264 is patented in some countries, so check that before you sell Velune itself.

Velune is not connected to the Blender Foundation or to the authors of Sculta.
