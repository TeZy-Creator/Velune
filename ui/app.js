// Start-up, header, history, approvals, command palette and keyboard.
import { $, $$, h, S, t, lang, api, get, post, act, apply, attempt, toast, sync, catchUp, refresh, onSync, primary, object, isMesh, select, setPart, freeNodeId } from "./state.js";
import * as view from "./view.js";
import * as panels from "./panels.js";
import * as time from "./timeline.js";
import * as library from "./library.js";

const seg = (el, items, current, pick) => el.replaceChildren(...items.map(([id, label, key]) =>
  h("button", { role: "radio", "aria-checked": String(current() === id), title: `${t(label)} (${key})`, onclick: () => pick(id) }, label)));
const MODES = [["object", "Object", "1"], ["face", "Face", "2"], ["edge", "Edge", "3"], ["vertex", "Vertex", "4"]];
const TOOLS = [["select", "Select", "Q"], ["move", "Move", "W"], ["rotate", "Rotate", "E"], ["scale", "Scale", "R"], ["push", "Push", "T"], ["sculpt", "Sculpt", "B"]];
export function setMode(m) {
  S.mode = m;
  S.part = null;
  if (m === "face" || m === "edge") { if (S.tool === "move" || S.tool === "sculpt") S.tool = "push"; } else if (S.tool === "push") S.tool = "move";
  refresh();
}
function setTool(tool) {
  if (tool === "push" && !["face", "edge"].includes(S.mode)) { S.mode = "face"; S.part = null; }
  if (tool === "sculpt") {
    if (!isMesh()) return toast("Select what to sculpt first. In a piece of several parts, click the part once more.", true);
    S.mode = "object";
  }
  S.tool = tool;
  refresh();
}

// ---- header, footer ----------------------------------------------------------------------------

const policyName = (p) => (p.mode === "auto" ? (p.ask?.includes("delete") ? "careful" : "auto") : p.mode);
const POLICIES = { auto: { mode: "auto", ask: ["open"] }, careful: { mode: "auto", ask: ["open", "delete", "bake", "files"] }, approve: { mode: "approve", ask: [] }, read_only: { mode: "read_only", ask: [] } };
const who = (by) => (by === "human" ? t("You") : by.agent);

function header() {
  $("#filename").textContent = S.file ? S.file.split(/[\\/]/).pop().replace(/\.(velune|forma)$/, "") : t("Untitled");
  $("#unsaved").hidden = !S.unsaved;
  document.title = `${$("#filename").textContent}${S.unsaved ? " •" : ""} – Velune`;
  seg($("#modes"), MODES, () => S.mode, setMode);
  seg($("#tools"), TOOLS, () => S.tool, setTool);
  $("#policy").value = policyName(S.policy);
  const b = $("#brush");
  b.hidden = S.tool !== "sculpt";
  if (!b.hidden && !b.childElementCount) {
    const range = (k, min, max) => h("input", { type: "range", min, max, step: 0.01, value: view.brush[k], oninput: (e) => (view.brush[k] = +e.target.value) });
    b.append(h("select", { "aria-label": "Brush", title: "Shift smooths, Ctrl does the opposite", onchange: (e) => { view.brush.brush = e.target.value; e.target.blur(); } }, view.BRUSHES.map(([x, name]) => h("option", { value: x }, name))),
      h("label", {}, "Size", range("size", 0.02, 0.6)), h("label", {}, "Strength", range("strength", 0.05, 1)));
  }
}

function timeline() {
  const { done, undone } = S.history, el = $("#history"), now = done.at(-1)?.id ?? 0;
  const mark = (e, isUndone) => h("button", {
    className: [e.by !== "human" && "agent", isUndone && "undone", e.id === now && !isUndone && "now"].filter(Boolean).join(" "),
    title: `${t(e.label)}\n${who(e.by)}, ${new Date(e.time * 1000).toLocaleTimeString()}\n${t(isUndone ? "Click to redo up to here" : "Click to go back to right after this")}`,
    onclick: () => attempt(async () => {
      if (isUndone) for (let i = 0; i <= undone.findIndex((u) => u.id === e.id); i++) await api("redo");
      else await api("rollback", { to: e.id });
      await sync();
    }),
  }, e.id === now && !isUndone && h("span", {}, e.label));
  const start = h("button", { title: "The beginning", onclick: () => attempt(async () => { await api("rollback", { to: 0 }); await sync(); }) });
  if (el.dataset.key !== `${now}/${undone.length}/${done.length}/${done.at(-1)?.label}`) {
    el.dataset.key = `${now}/${undone.length}/${done.length}/${done.at(-1)?.label}`;
    el.replaceChildren(...(done.length + undone.length ? [start] : []), ...done.map((e) => mark(e, false)), ...undone.map((e) => mark(e, true)));
    $(".now", el)?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }
  $("#undo").disabled = !done.length;
  $("#redo").disabled = !undone.length;
  status();
}
let statusFor = "";
async function status() {
  const id = primary(), key = `${id}/${S.rev}/${S.objects.length}/${JSON.stringify(S.part?.select)}`;
  if (key === statusFor) return;
  statusFor = key;
  const el = $("#status");
  if (!id) return (el.textContent = t`Objects: ${Object.keys(S.doc.objects).length}`);
  if (S.part) return (el.textContent = S.part.faces ? `${t`Faces: ${S.part.faces.length}`}  ${S.part.select.tag ?? ""}` : S.part.edges ? t`Edges: ${S.part.edges.length}` : t`Vertices: ${S.part.verts.length}`);
  try {
    const o = await api("inspect", { object: id });
    if (key !== statusFor) return;
    el.textContent = o.size ? `${o.size.map((x) => +x.toFixed(3)).join(" × ")} m   ${o.faces ? t`Faces: ${o.faces}` : ""}${o.closed === false ? `   ${t("open surface")}` : ""}` : "";
    const bad = o.problems?.filter((p) => p.level === "error" || p.code === "self_intersection") ?? [];
    if (bad.length) $("#right").prepend(...bad.map((p) => h(`div.problem.${p.level}`, {}, p.message, h("small", {}, p.fix))));
  } catch { el.textContent = ""; }
}

function proposals() {
  const list = S.history.proposals;
  $("#proposals").replaceChildren(...list.map((p) => {
    const reason = h("input", { type: "text", placeholder: "Reason, if you reject (the agent reads it)" });
    const preview = S.preview === p.id;
    return h("div.proposal", {},
      h("p", {}, h("b", {}, who(p.by)), t` wants to: ${t(p.label)}`, h("br"), h("small", {}, p.changed ? t`Changes ${p.changed.map((c) => c.replace(/^object:/, "")).join(", ")}` : p.params?.path ?? "Replaces the open project")),
      p.method === "apply" && h("p", {}, reason),
      h("div.actions", {}, p.changed && h("button", { onclick: () => { S.preview = preview ? null : p.id; attempt(sync); } }, preview ? "Hide preview" : "Preview"),
        h("button", { onclick: () => decide(p.id, "reject", reason.value) }, "Reject"), h("button.go", { onclick: () => decide(p.id, "approve") }, "Approve")));
  }));
}
const decide = (id, verdict, reason) => attempt(async () => {
  S.preview = null;
  const r = await api(verdict, { id, reason });
  if (r.status === "failed") toast(t`It could no longer be applied: ${r.result.error}`);
  await sync();
});

// ---- commands ----------------------------------------------------------------------------------

const START = {
  box: { size: [1, 1, 1] }, sphere: { radius: 0.5 }, cylinder: { radius: 0.5, height: 1 }, torus: { radius: 0.5, tube: 0.15 }, plane: { size: [2, 2], segments: [8, 8] },
  extrude_profile: { points: [[-0.5, -0.5], [0.5, -0.5], [0.5, 0], [0, 0], [0, 0.5], [-0.5, 0.5]], height: 0.5 },
  revolve: { points: [[0, 0], [0.3, 0], [0.35, 0.1], [0.12, 0.5], [0.2, 0.9], [0.16, 0.9], [0.08, 0.5], [0, 0.45]] },
  sweep: { path: [[0, 0, 0], [0, 0, 0.6], [0.4, 0, 1], [1, 0, 1]], radius: 0.08, smooth: 8 },
  loft: { sections: [[[-0.5, -0.5, 0], [0.5, -0.5, 0], [0.5, 0.5, 0], [-0.5, 0.5, 0]], [[-0.3, -0.3, 0.6], [0.3, -0.3, 0.6], [0.3, 0.3, 0.6], [-0.3, 0.3, 0.6]], [[-0.4, -0.2, 1], [0.4, -0.2, 1], [0.4, 0.2, 1], [-0.4, 0.2, 1]]], smooth: 6 },
  blob: { shapes: [{ shape: "ellipsoid", center: [0, 0, 0.5], radii: [0.5, 0.4, 0.5] }, { shape: "capsule", a: [0, 0, 0.8], b: [0, 0, 1.3], ra: 0.2, rb: 0.28 }], blend: 0.15 },
  text: { text: "VELUNE", size: 0.5 }, helix: { radius: 0.4, pitch: 0.2, turns: 5, tube: 0.04 },
  terrain: { size: [10, 10], height: 1.5, feature: 5 }, hull: { points: [[0, 0, 0], [1, 0, 0], [0, 1, 0], [1, 1, 0.2], [0.5, 0.5, 1]] },
};
/** Sensible first values for a step, scaled to the object it is added to. */
function first(op, size, faces) {
  const k = +(size * 0.05).toPrecision(1), top = { side: "top" };
  return {
    transform: S.part ? { select: S.part.select } : {}, extrude: { select: faces ?? top, distance: k * 2 }, inset: { select: faces ?? top, width: k }, bevel: { select: S.part?.select ?? { sharper_than: 30 }, width: k / 2, segments: 3 },
    cut: { origin: [0, 0, 0] }, delete: { select: faces ?? top }, bridge: { from: { side: "left" }, to: { side: "right" } }, solidify: { thickness: k / 2 }, mirror: { axis: "x" }, array: { count: 3, offset: [+(size * 1.2).toPrecision(2), 0, 0] },
    radial_array: { count: 6, center: [+size.toPrecision(2), 0, 0] }, displace: { strength: k, feature: k * 5 }, deform: { kind: "twist", axis: "z", amount: 45 }, sculpt: { strokes: [] }, simplify: { tolerance: k / 10 },
    lattice: { radius: k / 4 }, remesh: { size: +(size / 40).toPrecision(2) }, path_array: { path: [[0, 0, 0], [2, 0, 0], [3, 2, 0]], count: 8, smooth: 8 },
    tag: { select: faces ?? top, name: "part" }, paint: { select: faces ?? top, material: Object.keys(S.doc.materials)[0] ?? "" }, subdivide: { levels: 1 },
  }[op] ?? {};
}
async function addShape(op) {
  const name = t(op.replace(/_/g, " ").replace(/^./, (c) => c.toUpperCase())), at = view.cursorPoint();
  let id = op, i = 2;
  while (S.doc.objects[id]) id = `${op}_${i++}`;
  const put = Object.keys(S.doc.objects).length ? [+at[0].toFixed(2), +at[1].toFixed(2), 0] : [0, 0, 0];
  await apply([{ cmd: "add_object", id, name: id === op ? name : `${name} ${i - 1}`, nodes: [{ op, ...START[op] }] }, { cmd: "place", id, at: "bottom", to: { point: put } }], t`Add ${name.toLowerCase()}`);
  S.mode = "object";
  if (["select", "push"].includes(S.tool)) S.tool = "move";
  select(id);
  S.step = object(id).output;
  refresh();
  if (Object.keys(S.doc.objects).length === 1) view.frame();
}
async function addStep(op) {
  const id = primary(), info = await api("inspect", { object: id }), node = freeNodeId(op), faces = S.part?.faces ? S.part.select : null;
  await apply([{ cmd: "add_node", object: id, node: { op, id: node, ...first(op, Math.max(...info.size)*1, faces) } }]);
  S.step = node;
  if (["extrude", "inset"].includes(op)) await setPart({ select: { tag: `${node}.${op === "extrude" ? "cap" : "inner"}` } }).then(() => (S.mode = "face"));
  else S.part = null;
  refresh();
}
/** The first selected object is kept; the others become live, hidden cutters. */
async function combine(mode) {
  const [target, ...tools] = S.objects.filter((o) => isMesh(o));
  const refs = tools.map((t, i) => [t, `with_${t}`.slice(0, 60) + (object(target).nodes.some((n) => n.id === `with_${t}`) ? `_${freeNodeId("n", target)}` : "")]);
  await apply([...refs.map(([t, id]) => ({ cmd: "add_node", object: target, node: { op: "object", id, object: t } })),
    { cmd: "add_node", object: target, node: { op: "boolean", mode, inputs: [object(target).output, ...refs.map((r) => r[1])] } },
    ...tools.map((t) => ({ cmd: "update_object", id: t, visible: false }))], `${mode[0].toUpperCase()}${mode.slice(1)}`);
  select(target);
}
async function group() {
  const ids = S.objects;
  let id = "group", i = 2;
  while (S.doc.objects[id]) id = `group_${i++}`;
  await apply([{ cmd: "add_object", kind: "group", id, name: t("Group") }, ...ids.map((o) => ({ cmd: "update_object", id: o, parent: id }))], "Group");
  select(id);
}
const add = (kind, extra) => async () => { const r = await apply([{ cmd: "add_object", kind, ...(typeof extra === "function" ? extra() : extra) }], t`Add ${t(kind)}`); select(r.changed.find((c) => c.startsWith("object:")).slice(7)); };
const remove = () => {
  if (S.key) return time.deleteKey();
  if (S.part?.faces) return act({ cmd: "add_node", object: primary(), node: { op: "delete", select: S.part.select } }, "Delete faces").then(() => setPart(null));
  if (S.objects.length) return act({ cmd: "delete_objects", ids: S.objects }, S.objects.length > 1 ? t`Delete ${S.objects.length} objects` : t`Delete ${object().name}`);
};
const duplicate = (linked) => async () => { const ids = S.objects, r = await apply(ids.map((id) => ({ cmd: "duplicate", id, linked })), "Duplicate"); select(r.changed.filter((c) => c.startsWith("object:")).map((c) => c.slice(7)).filter((id) => !S.doc.objects[id].parent || !r.changed.includes(`object:${S.doc.objects[id].parent}`))); };
const undo = (m) => () => attempt(async () => { await api(m); await sync(); });

async function askPath(mode) {
  const name = S.file ? S.file.split(/[\\/]/).pop().replace(/\.\w+$/, "") : "untitled";
  try { return (await post("/pick", { mode, name })).path; } catch {
    // Without a desktop window there is no native dialog.
    return new Promise((done) => {
      const input = h("input", { type: "text", placeholder: "Full path" }), d = $("#ask");
      d.replaceChildren(h("h3", {}, t`Path to ${t(mode)}`), h("form", { method: "dialog", onsubmit: () => done(input.value || null) }, h("p", {}, input), h("div.actions", {}, h("button", { type: "button", onclick: () => d.close() }, "Cancel"), h("button.go", {}, "OK"))));
      d.onclose = () => done(null);
      d.showModal();
    });
  }
}
/** Offers to save before unsaved work would be replaced. */
const confirmLoss = () => !S.unsaved ? Promise.resolve(true) : new Promise((done) => {
  const d = $("#ask"), end = (v) => () => { d.onclose = null; d.close(); done(v); };
  d.replaceChildren(h("h3", {}, "Unsaved changes"), h("p", {}, "The open project has changes that are not saved."), h("div.actions", {}, h("button", { onclick: end(false) }, "Cancel"), h("button", { onclick: end(true) }, "Discard them"), h("button.go", { onclick: async () => { end()(); done(!!(await save())); } }, "Save first")));
  d.onclose = () => done(false);
  d.showModal();
});
const file = {
  new: async () => (await confirmLoss()) && attempt(async () => { await api("new"); select([]); await sync(); }),
  open: async () => { if (!(await confirmLoss())) return; const path = await askPath("open"); if (path) await attempt(async () => { await api("open", { path }); select([]); await sync(); view.frame(); }); },
  import: async () => { const path = await askPath("import"); if (path) await attempt(async () => { const r = await api("import", { path }); await sync(); select(r.changed.find((c) => c.startsWith("object:")).slice(7)); view.frame(); if (r.notes) toast(r.notes.join("\n"), true); }); },
  export: async () => { const path = await askPath("export"); if (path) await attempt(async () => { const r = await api("export", { path, overwrite: true, ...(S.objects.length ? { objects: S.objects } : {}) }); toast([t`Exported ${r.objects.length} objects (${r.units})`, ...(r.notes ?? [])].join("\n"), true); }); },
};
async function save(as = false) {
  let path = null;
  if (as || !S.file) { path = await askPath("save"); if (!path) return null; }
  return attempt(async () => { const r = await api("save", path ? { path, overwrite: true } : null); await sync(); toast("Saved", true); return r; });
}
async function connect() {
  const i = await (await get("/info")).json(), d = $("#ask");
  d.replaceChildren(h("h3", {}, "Connect an agent"),
    h("p", {}, "Agents work in this window with you over MCP. For Claude Code, run:"), h("pre", {}, `claude mcp add velune -- "${i.exe}" mcp`), h("p", {}, "For Codex:"), h("pre", {}, `codex mcp add velune -- "${i.exe}" mcp`),
    h("p", {}, "For other clients, add this to their MCP configuration:"), h("pre", {}, JSON.stringify({ mcpServers: { velune: { command: i.exe, args: ["mcp"] } } }, null, 2)),
    h("div.actions", {}, h("button.go", { onclick: () => d.close() }, "Close")));
  d.onclose = null;
  d.showModal();
}

/** Everything a person can do, with the same names agents use. */
function actions() {
  const out = [], put = (name, note, run, key = "") => out.push({ name: t(name), en: name, note: t(note ?? ""), run, key });
  const title = (s) => s.replace(/_/g, " ").replace(/^./, (c) => c.toUpperCase());
  const meshes = S.objects.filter((o) => isMesh(o)).length;
  if (meshes > 1) for (const [m, n] of [["union", "Merge into the first selected object"], ["difference", "Cut the others out of the first selected object"], ["intersection", "Keep only what they share"]]) put(title(m), n, () => combine(m));
  const steps = Object.entries(S.ops.ops).filter(([k, v]) => !v.generator && !["boolean", "join", "scatter"].includes(k)).map(([k, v]) => [title(k), v.doc, () => (k === "sculpt" ? setTool("sculpt") : addStep(k))]);
  const shapes = Object.keys(START).map((k) => [title(k), S.ops.ops[k]?.doc, () => addShape(k)]);
  // With something selected a person more often wants to change it than to add another shape.
  (meshes ? [...steps, ...shapes] : shapes).forEach((a) => put(...a));
  Object.keys(S.ops.environments).forEach((e) => put(t`Light: ${t(title(e))}`, "Set the mood of the whole scene", () => apply([{ cmd: "set_environment", set: { preset: e } }], t`Light: ${t(title(e))}`)));
  put("Camera from this view", "Add a camera that sees what you see now", add("camera", () => ({ name: t("Camera"), ...view.viewpoint() })));
  for (const q of ["auto", "low", "medium", "high"]) put(t`Quality: ${t(title(q))}`, view.quality.choice === q ? (q === "auto" ? t`In use, now ${t(view.quality.level)}` : "In use") : "How much work the 3D view may give your computer", () => view.setQuality(q));
  put(S.time === null ? "Animate" : "Close the timeline", "Show the timeline; changes are recorded at its time", time.toggle, "A");
  if (S.objects.length) for (const [m, note] of time.MOTIONS) put(t`Motion: ${time.motionName(m)}`, note, () => time.motion(m));
  const [skin, ...bones] = [...S.objects.filter((o) => isMesh(o)), ...S.objects.filter((o) => object(o).kind === "group")];
  if (meshes === 1 && bones.length) put("Bind to joints", "The mesh bends when the selected groups turn", () => apply([{ cmd: "rig", id: skin, bones }], "Bind to joints"));
  if (meshes === 1 && object(skin).rig) put("Free from joints", "Keep the mesh as it was when it was bound", () => apply([{ cmd: "rig", id: skin }], "Free from joints"));
  const bodies = S.objects.filter((o) => ["mesh", "group"].includes(object(o).kind));
  if (bodies.length) for (const [body, name, note] of panels.BODIES) if (body !== "fixed" || bodies.some((o) => object(o).physics)) put(body === "fixed" ? "Physics: end" : t`Physics: ${t(name).toLowerCase()}`, note, async () => {
    await apply([{ cmd: "physics", ids: bodies, set: { body } }], t`Physics: ${t(name).toLowerCase()}`);
    if (["solid", "cloth", "liquid"].includes(body)) { time.rewind(); await time.play(); }
  });
  if (bodies.length) put("Physics: breaks when it falls", "Into shards, on the ground or when something hits it", async () => {
    await apply([{ cmd: "physics", ids: bodies, set: { body: "solid", breaks: 0.4 } }], "Physics: breaks when it falls");
    time.rewind(); await time.play();
  });
  put("Sun", "Add a sun that replaces the built-in one", add("light", { name: t("Sun"), position: [3, -3, 5], look_at: [0, 0, 0] }));
  put("Point light", "Add a lamp", add("light", { name: t("Lamp"), position: [1, -1, 2], light: { light: "point", intensity: 20 } }));
  put("Spot light", "Add a spot", add("light", { name: t("Spot"), position: [2, -2, 3], look_at: [0, 0, 0], light: { light: "spot", intensity: 60 } }));
  put("Camera", "Add a camera", add("camera", { name: t("Camera"), position: [4, -5, 3], look_at: [0, 0, 0.5] }));
  if (S.objects.length) {
    put("Group", "Put the selection under one parent", group, "Ctrl G");
    put("Duplicate", "Copy the selection", duplicate(false), "Ctrl D");
    put("Linked copy", "Copy that follows the original's shape", duplicate(true), "Alt D");
    put("Delete", "Delete the selection", remove, "Del");
    if (meshes) put("Bake", "Replace the recipe by its result", () => act(S.objects.filter((o) => isMesh(o)).map((object) => ({ cmd: "bake", object })), "Bake"));
  }
  for (const p of S.ops.pieces) put(library.nameOf(p), "From the library", () => library.addPiece(p));
  put("Library", "Ready-made pieces and materials", library.toggle, "L");
  put("Check for problems", "Open edges, self-intersections, floating parts", async () => {
    const v = await api("validate"), d = $("#ask");
    d.replaceChildren(h("h3", {}, v.issues.length ? t`${v.issues.length} findings` : "No problems found"), ...v.issues.map((i) => h(`div.problem.${i.level}`, {}, `${S.doc.objects[i.object]?.name ?? i.object}: ${t(i.message)}`, h("small", {}, i.fix))), h("div.actions", {}, h("button.go", { onclick: () => d.close() }, "Close")));
    d.onclose = null;
    d.showModal();
  });
  FILE_MENU.forEach(([n, run, key]) => put(n, "", run, key));
  return out;
}
const FILE_MENU = [["New project", file.new, ""], ["Open…", file.open, "Ctrl O"], ["Save", () => save(), "Ctrl S"], ["Save as…", () => save(true), "Ctrl Shift S"], ["Import…", file.import, "Ctrl I"], ["Export…", file.export, "Ctrl E"], ["Export video…", () => time.video(askPath), ""],
  [lang === "es" ? "English" : "Español", () => { localStorage.lang = lang === "es" ? "en" : "es"; location.reload(); }, ""]];

function palette() {
  const d = $("#palette"), input = $("input", d), list = $(".list", d), all = actions();
  let shown = [], at = 0;
  const paint = () => {
    const q = input.value.trim().toLowerCase();
    const score = (a) => { const n = [a.name, a.en].find((x) => x.toLowerCase().includes(q))?.toLowerCase() ?? ""; return !q ? 1 : n.startsWith(q) ? 4 : n.includes(q) ? 3 : a.note.toLowerCase().includes(q) ? 1 : 0; };
    shown = all.map((a, i) => [score(a), -i, a]).filter((x) => x[0]).sort((a, b) => b[0] - a[0] || b[1] - a[1]).map((x) => x[2]);
    at = Math.min(at, Math.max(0, shown.length - 1));
    list.replaceChildren(...(shown.length ? shown.map((a, i) => h("div.item", { role: "option", "aria-selected": String(i === at), onclick: () => run(a), onpointermove: () => i !== at && ((at = i), mark()) }, h("b", {}, a.name), h("span", {}, a.note), a.key && h("kbd", {}, a.key))) : [h("div.note", {}, "Nothing matches.")]));
  };
  const mark = () => { [...list.children].forEach((c, i) => c.setAttribute("aria-selected", String(i === at))); };
  const run = (a) => { d.close(); attempt(a.run); };
  input.value = "";
  input.oninput = () => { at = 0; paint(); };
  input.onkeydown = (e) => {
    const move = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (move) { e.preventDefault(); at = (at + move + shown.length) % shown.length; mark(); list.children[at]?.scrollIntoView({ block: "nearest" }); }
    if (e.key === "Enter" && shown[at]) { e.preventDefault(); run(shown[at]); }
  };
  d.onclick = (e) => e.target === d && d.close();
  paint();
  d.showModal();
}
function menu(anchor, items) {
  $(".menu-pop")?.remove();
  const r = anchor.getBoundingClientRect(), close = () => { m.remove(); removeEventListener("pointerdown", away, true); };
  const away = (e) => !m.contains(e.target) && close();
  const m = h("div.menu-pop", { role: "menu", style: `left:${r.left}px;top:${r.bottom + 3}px`, onkeydown: (e) => e.key === "Escape" && close() }, items.map(([n, run, key]) => h("button", { role: "menuitem", onclick: () => { close(); attempt(run); } }, n, h("kbd", {}, key))));
  document.body.append(m);
  $("button", m).focus();
  addEventListener("pointerdown", away, true);
}

// ---- keyboard ----------------------------------------------------------------------------------

addEventListener("keydown", (e) => {
  const typing = /INPUT|TEXTAREA|SELECT/.test(document.activeElement?.tagName) || $("dialog[open]");
  const key = e.key.toLowerCase(), mod = e.ctrlKey || e.metaKey;
  const go = (f) => { e.preventDefault(); attempt(f); };
  if (mod && key === "s") return go(() => save(e.shiftKey));
  if (typing) return;
  if (mod) {
    const f = { k: palette, z: undo(e.shiftKey ? "redo" : "undo"), y: undo("redo"), o: file.open, i: file.import, e: file.export, d: duplicate(false), g: group, a: () => select(Object.keys(S.doc.objects)) }[key];
    if (f && (S.objects.length || !["d", "g"].includes(key))) go(f);
    return;
  }
  if (e.altKey) { if (key === "d" && S.objects.length) go(duplicate(true)); return; }
  const mode = MODES.find((m) => m[2] === key), tool = TOOLS.find((t) => t[2].toLowerCase() === key);
  if (mode) return go(() => setMode(mode[0]));
  if (tool) return go(() => setTool(tool[0]));
  const f = { f: view.frame, x: () => view.look("edges"), 0: () => view.look("iso"), 7: () => view.look(e.ctrlKey ? "back" : "front"), 8: () => view.look("right"), 9: () => view.look("top"), delete: remove, backspace: remove, a: time.toggle, l: library.toggle, p: time.play, k: time.setKeys, ",": () => time.step(-1), ".": () => time.step(1), " ": palette,
    h: () => S.objects.length && act(S.objects.map((id) => ({ cmd: "update_object", id, visible: !S.doc.objects[id].visible }))),
    escape: () => (S.part ? setPart(null) : S.mode !== "object" ? setMode("object") : S.tool === "sculpt" ? setTool("move") : select([])) }[key];
  // A focused button keeps its own space key.
  if (f && !(key === " " && document.activeElement?.tagName === "BUTTON")) go(f);
});

// ---- start -------------------------------------------------------------------------------------

let quiet;
function activity(list) {
  const a = list.at(-1), el = $("#activity");
  if (!a) return;
  el.textContent = `${a.agent}: ${a.text}`;
  el.className = a.ok ? "" : "failed";
  clearTimeout(quiet);
  quiet = setTimeout(() => el.classList.add("old"), 4000);
}
async function follow() {
  for (let n = 0; ; ) {
    try {
      const r = await get(`/events?rev=${S.rev}&activity=${n}`);
      if (!r.ok) throw new Error();
      const e = await r.json();
      activity(e.activity);
      n = e.activity.at(-1)?.n ?? n;
      await catchUp(e.rev);
    } catch {
      toast("The connection to Velune was lost. Trying again…");
      await new Promise((r) => setTimeout(r, 2000));
    }
  }
}

/** Asks GitHub once a day which version is the newest. Nothing about the person or the project is sent. */
async function news() {
  const { version } = await (await get(`/info?lang=${lang}`)).json();
  if (Date.now() - (localStorage.asked ?? 0) > 864e5) {
    const r = await fetch("https://api.github.com/repos/TeZy-Creator/Velune/releases?per_page=1", { referrerPolicy: "no-referrer" });
    localStorage.asked = Date.now();
    if (r.ok) localStorage.newest = (await r.json())[0]?.tag_name?.replace(/^v/, "") ?? "";
  }
  const newest = localStorage.newest ?? "", b = $("#news");
  b.hidden = !/^[\d.]+$/.test(newest) || newest.localeCompare(version, "en", { numeric: true }) <= 0;
  b.textContent = t`Velune ${newest} is out`;
  b.title = t`You have ${version}. Opens the download page in your browser`;
  b.onclick = () => attempt(() => post("/releases"));
}
/** The fixed texts of the page. */
function translate() {
  document.documentElement.lang = lang;
  for (const el of $$("[title], [placeholder], [aria-label]")) for (const a of ["title", "placeholder", "aria-label"]) if (el.hasAttribute(a)) el.setAttribute(a, t(el.getAttribute(a)));
  const texts = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (texts.nextNode()) { const n = texts.currentNode, s = n.data.trim(); if (s) n.data = n.data.replace(s, () => t(s)); }
}

async function main() {
  translate();
  $("#file").onclick = (e) => menu(e.currentTarget, FILE_MENU);
  $("#add").onclick = $("#empty-add").onclick = palette;
  $("#connect").onclick = $("#empty-connect").onclick = () => attempt(connect);
  $("#undo").onclick = undo("undo");
  $("#redo").onclick = undo("redo");
  $("#policy").onchange = (e) => { e.target.blur(); attempt(() => api("policy", POLICIES[e.target.value]).then(() => sync())); };
  $$("#views button").forEach((b) => (b.onclick = () => view.look(b.dataset.view)));
  panels.openPalette.show = palette;
  panels.presetMenu.show = menu;
  panels.physicsTime.freeze = (ids) => act({ cmd: "freeze", ids, t: +(S.time ?? 0).toFixed(3) }, "Keep as it is now").then(() => S.time !== null && time.toggle());
  panels.physicsTime.play = () => { time.rewind(); time.play(); };
  panels.seeThrough.run = (id) => { view.setEye(id); refresh(); };
  panels.pickPicture.run = async (id) => { const image = await askPath("picture"); if (image) await act({ cmd: "set_material", id, set: { image } }, "Picture"); };
  const screen = view.start();
  screen.catch(() => {}); // reported below, together with the rest
  S.ops = await api("ops");
  panels.start();
  time.start();
  library.start();
  $("#empty-library").onclick = library.toggle;
  onSync(() => { header(); timeline(); proposals(); });
  await Promise.all([screen, sync(view.load)]);
  view.frame();
  follow();
  news().catch(() => {}); // without internet there is no news
}
main().catch((e) => toast(/token/.test(e.message) ? "This page needs the address Velune printed when it started." : t`Velune could not start: ${e.message}`));
