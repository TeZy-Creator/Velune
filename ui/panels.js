// Side panels: object tree, parameters, materials and the inspector with the recipe.
import { $, $$, h, S, t, own, api, act, toast, refresh, onSync, primary, object, isMesh, select, setPart, gesture, same } from "./state.js";

const ICONS = {
  mesh: "M2 4.5 7 2l5 2.5v5L7 12 2 9.5ZM2 4.5 7 7l5-2.5M7 7v5", group: "M1.5 3.5h4l1 1.5h6v6h-11Z",
  light: "M7 2v1.5M7 10.5V12M2 7h1.5M10.5 7H12M3.5 3.5l1 1M9.500 9.500l1 1M3.500 10.500l1-1M9.500 4.500l1-1M9 7A2 2 0 1 1 5 7 2 2 0 0 1 9 7Z", camera: "M1.500 4.500h7v6h-7ZM8.500 7l4-2v5l-4-2",
  effect: "M7 1.500C7.500 4 10.500 5 10.500 8.500A3.500 3.500 0 0 1 3.500 8.500C3.500 7 4.500 6 5 5 5.500 6 6 6 6.500 6 7 5 6.500 3 7 1.500Z",
};
const icon = (k) => { const s = document.createElementNS("http://www.w3.org/2000/svg", "svg"); s.setAttribute("viewBox", "0 0 14 14"); s.innerHTML = `<path d="${ICONS[k]}"/>`; return s; };
const words = (s) => s.replace(/_/g, " ");
const title = (s) => words(s)[0].toUpperCase() + words(s).slice(1);

/** Rebuilding a panel would steal the focus from a field someone is typing in. */
const busy = (el) => el.contains(document.activeElement) && /INPUT|TEXTAREA|SELECT/.test(document.activeElement.tagName);
function fill(el, ...children) {
  if (el.dataset.scrub) return;
  const f = document.activeElement, key = el.contains(f) && f.dataset?.key;
  const top = el.scrollTop;
  el.replaceChildren(...children.flat(Infinity).filter(Boolean));
  el.scrollTop = top;
  if (key) $(`[data-key="${CSS.escape(key)}"]`, el)?.focus();
}

// ---- number fields -----------------------------------------------------------------------------

/** Text → number, "=expression" or undefined when it is neither. */
export function parse(text) {
  const t = text.trim();
  if (t.startsWith("=")) return t;
  const n = Number(t.replace(",", "."));
  return t !== "" && Number.isFinite(n) ? n : /^[\w\s.+\-*/()%^,]+$/.test(t) && t ? `=${t}` : undefined;
}
const show = (v) => (typeof v === "number" ? String(+v.toFixed(5)) : v ?? "");

function number(value, set, { key, placeholder } = {}) {
  const input = h("input", { type: "text", value: show(value), placeholder: show(placeholder), "data-key": key, spellcheck: false });
  input.onfocus = () => input.select();
  input.onkeydown = (e) => {
    if (e.key === "Enter") input.blur();
    if (e.key === "Escape") { input.value = show(value); input.blur(); }
  };
  input.onchange = () => {
    const v = input.value.trim() === "" ? null : parse(input.value);
    input.classList.toggle("bad", v === undefined);
    if (v !== undefined) set(v);
  };
  return input;
}

/** Label that changes a number by dragging. `get` returns the current value, `send` gives commands for a new one. */
function scrub(text, get, commands, tip) {
  const l = h("label", { title: tip ?? text }, text);
  if (typeof get() !== "number") return l;
  l.classList.add("scrub");
  l.onpointerdown = (e) => {
    const v0 = get(), x0 = e.clientX, live = gesture(title(l.textContent)), panel = l.closest("aside");
    const field = l.nextElementSibling?.matches?.("input") ? l.nextElementSibling : null;
    let moved = false;
    l.setPointerCapture(e.pointerId);
    panel.dataset.scrub = "1";
    l.onpointermove = (e) => {
      const d = e.clientX - x0;
      if (!moved && Math.abs(d) < 3) return;
      moved = true;
      const step = Math.max(Math.abs(v0), 0.1) * (e.shiftKey ? 0.001 : 0.01);
      const v = Number.isInteger(v0) && Math.abs(v0) >= 1 && get.integer ? Math.round(v0 + d / 8) : +(v0 + d * step).toPrecision(4);
      if (field) field.value = show(v);
      live.send(commands(v));
    };
    l.onpointerup = l.onpointercancel = async () => {
      l.onpointermove = l.onpointerup = l.onpointercancel = null;
      await live.end();
      delete panel.dataset.scrub;
      refresh();
    };
  };
  return l;
}
const vector = (value, set, key, size = 3, placeholder = []) => h("div.vec", {}, Array.from({ length: size }, (_, i) =>
  number(value?.[i], (v) => set(Array.from({ length: size }, (_, k) => (k === i ? v ?? placeholder[k] ?? 0 : value?.[k] ?? placeholder[k] ?? 0))), { key: `${key}.${i}`, placeholder: placeholder[i] })));

// ---- objects -----------------------------------------------------------------------------------

const hidden = (o, on) => act({ cmd: "update_object", id: o, visible: !on });
function tree() {
  const list = $("#objects .list");
  if (busy(list)) return;
  const kids = {};
  for (const [id, o] of Object.entries(S.doc.objects)) (kids[o.parent ?? ""] ??= []).push(id);
  const rows = [], next = new Map();
  const walk = (parent, depth) => (kids[parent] ?? []).forEach((id) => {
    const looks = `${depth} ${S.objects.includes(id)} ${S.view.errors?.[id]}`, o = S.doc.objects[id], old = known.get(id);
    const e = old?.o === o && old.looks === looks ? old : { o, looks, row: treeRow(id, depth) };
    next.set(id, e);
    rows.push(e.row);
    walk(id, depth + 1);
  });
  walk("", 0);
  known = next;
  // With thousands of rows it matters to touch only the few that changed.
  const fresh = rows.filter((r, i) => list.children[i] !== r);
  if (rows.length && rows.length === list.children.length && fresh.every((r) => !r.isConnected)) rows.forEach((r, i) => list.children[i] !== r && list.children[i].replaceWith(r));
  else fill(list, rows.length ? rows : h("div.note", {}, "Nothing here yet."));
}
/** Rows of the tree with what they were made from. */
let known = new Map();
function treeRow(id, depth) {
  const o = S.doc.objects[id], error = S.view.errors?.[id];
  const row = h("div.row.tree", { role: "treeitem", draggable: true, title: error ?? id, style: `padding-left:${10 + depth * 14}px`, "aria-selected": String(S.objects.includes(id)) },
    icon(o.kind), h("span.name", {}, own(o.name)),
    h("button", { className: o.locked ? "" : "quiet", title: o.locked ? "Locked for agents. Click to unlock" : "Lock: agents may not change it", onclick: (e) => { e.stopPropagation(); act({ cmd: "update_object", id, locked: !o.locked }); } }, o.locked ? "locked" : "lock"),
    h("button", { className: o.visible ? "quiet" : "", onclick: (e) => { e.stopPropagation(); hidden(id, o.visible); } }, o.visible ? "hide" : "show"));
  row.classList.toggle("on", S.objects.includes(id));
  row.classList.toggle("off", !o.visible);
  row.classList.toggle("broken", !!error);
  row.onclick = (e) => { S.mode = "object"; select(id, e.shiftKey || e.ctrlKey); };
  row.ondblclick = () => rename(row, id, o.name);
  row.ondragstart = (e) => e.dataTransfer.setData("text/plain", id);
  drop(row, id);
  return row;
}
function drop(el, parent) {
  el.ondragover = (e) => { e.preventDefault(); e.stopPropagation(); el.classList.add("drop"); };
  el.ondragleave = () => el.classList.remove("drop");
  el.ondrop = (e) => {
    e.preventDefault();
    e.stopPropagation();
    el.classList.remove("drop");
    const id = e.dataTransfer.getData("text/plain");
    if (S.doc.objects[id] && id !== parent && (S.doc.objects[id].parent ?? "") !== parent) act({ cmd: "update_object", id, parent });
  };
}
function rename(row, id, name) {
  const input = h("input", { type: "text", value: name });
  $(".name", row).replaceWith(input);
  input.select();
  input.onkeydown = (e) => { if (e.key === "Escape") input.value = name; if (e.key === "Enter" || e.key === "Escape") input.blur(); };
  input.onblur = () => { const v = input.value.trim(); input.remove(); v && v !== name ? act({ cmd: "update_object", id, name: v }) : refresh(); };
}

// ---- parameters and materials ------------------------------------------------------------------

function params() {
  const list = $("#params .list");
  if (busy(list) && !list.contains(document.activeElement)) return;
  const set = (name) => (value) => value === null ? act({ cmd: "delete_param", name }) : act({ cmd: "set_param", name, value });
  const rows = Object.entries(S.doc.params).flatMap(([name, v]) => [
    scrub(own(name), () => v, (value) => [{ cmd: "set_param", name, value }], t`${name}: use it anywhere as =${name}. Clear the field to delete it`), number(v, set(name), { key: `param.${name}` })]);
  fill(list, rows.length ? h("div.fields", {}, rows) : h("div.note", {}, "Named numbers for any field, as =name."));
}
function newParam() {
  const list = $("#params .list"), name = h("input", { type: "text", placeholder: "name" }), value = h("input", { type: "text", placeholder: "value or =expression" });
  const done = async (e) => {
    if (e.key === "Escape") { document.activeElement.blur(); return params(); }
    if (e.key !== "Enter") return;
    if (!name.value) return name.focus();
    if (!value.value) return value.focus();
    const v = parse(value.value);
    if (v === undefined) return value.classList.add("bad");
    document.activeElement.blur();
    if (!(await act({ cmd: "set_param", name: name.value.trim(), value: v }))) params();
  };
  name.onkeydown = value.onkeydown = done;
  list.append(h("div.fields", {}, name, value));
  name.focus();
}

let openMaterial = null;
function materials() {
  const list = $("#materials .list");
  const rows = Object.entries(S.doc.materials).map(([id, m]) => [
    h("div.row", { onclick: () => { openMaterial = openMaterial === id ? null : id; materials(); } },
      h("span.swatch", { style: `background:${m.texture && m.color2 ? `linear-gradient(135deg, ${m.color} 55%, ${m.color2} 55%)` : m.color}` }), h("span.name", {}, own(id)),
      S.objects.length > 0 && h("button.quiet", { title: S.part?.faces ? "Paint the selected faces" : "Use for the selection", onclick: (e) => { e.stopPropagation(); use(id); } }, "use")),
    openMaterial === id && materialForm(id, m)]);
  if (!list.dataset.scrub) fill(list, rows.length ? rows.flat() : h("div.note", {}, "None yet; objects are plain grey."));
}
function use(id) {
  if (S.part?.faces) return act({ cmd: "add_node", object: primary(), node: { op: "paint", select: S.part.select, material: id } });
  return act(S.objects.filter((o) => isMesh(o)).map((o) => ({ cmd: "update_object", id: o, material: id })));
}
/** Native colour pickers and sliders fire many events; one gesture makes them one undo step. */
function live(panel, label, input, commands, done) {
  let g = null;
  input.oninput = () => { panel.dataset.scrub = "1"; g ??= gesture(label); g.send([commands()]); };
  input.onchange = async () => { const x = g; g = null; await x?.end(); delete panel.dataset.scrub; done(); };
  return input;
}
const nice = (s) => title(s);
function materialForm(id, m) {
  const list = $("#materials .list"), set = (x) => act({ cmd: "set_material", id, set: x });
  const send = (input, value) => live(list, t`Material ${id}`, input, () => ({ cmd: "set_material", id, set: value() }), materials);
  const color = (k, fallback) => { const i = h("input", { type: "color", value: m[k] ?? fallback }); return send(i, () => ({ [k]: i.value })); };
  const range = (k, max = 1) => { const i = h("input", { type: "range", min: 0, max, step: max / 100, value: m[k] }); return send(i, () => ({ [k]: +i.value })); };
  const choice = (names, current, first, pick) => h("select", { onchange: (e) => pick(e.target.value) }, h("option", { value: "" }, first), names.map((n) => h("option", { value: n, selected: n === current }, nice(n))));
  const picture = m.texture?.startsWith("image:");
  return h("div.fields", {},
    h("label", {}, "Preset"), choice(Object.keys(S.ops.materials), null, "Choose…", (p) => p && set({ preset: p })),
    h("label", {}, "Colour"), color("color"), h("label", {}, "Metallic"), range("metallic"), h("label", {}, "Roughness"), range("roughness"),
    h("label", {}, "Lacquer"), range("clearcoat"), h("label", {}, "Opacity"), range("opacity"),
    h("label", {}, "Texture"), choice(S.ops.textures, m.texture, picture ? "Picture" : "None", (t) => set({ texture: t || null })),
    m.texture && [!picture && [h("label", {}, "2nd colour"), color("color2", "#555555")], h("label", { title: "Metres per repeat" }, "Size"), number(m.texture_scale, (v) => typeof v === "number" && set({ texture_scale: v }), { key: `m.${id}.size` }),
      !picture && [h("label", {}, "Relief"), range("bump", 3)]],
    h("label", {}, "Glow"), color("emissive"), h("label", {}, "Glow power"), range("emissive_strength", 20),
    h("div.wide.actions", {}, h("button", { onclick: () => pickPicture.run(id) }, "Picture…"), h("button", { onclick: () => act({ cmd: "delete_material", id }) }, "Delete")));
}
export const pickPicture = { run: () => {} };
/** New materials start from a preset: a good look is one click, a custom one two. */
function newMaterial(e) {
  presetMenu.show(e.currentTarget, Object.entries(S.ops.materials).map(([name, p]) => [[h("span.swatch", { style: `background:${p.color}` }), nice(name)], async () => {
    let id = name, i = 2;
    while (S.doc.materials[id]) id = `${name}_${i++}`;
    const painted = S.part ? [] : S.objects.filter((o) => isMesh(o));
    openMaterial = id;
    await act([{ cmd: "set_material", id, set: { preset: name } }, ...painted.map((o) => ({ cmd: "update_object", id: o, material: id }))], t`Material ${t(nice(name))}`);
  }]));
}
export const presetMenu = { show: () => {} };

// ---- inspector ---------------------------------------------------------------------------------

function inspector() {
  const el = $("#right");
  if (el.dataset.scrub) return;
  const id = primary(), o = object();
  if (!o) return fill(el, environment());
  const set = (k, d) => (v) => act({ cmd: "update_object", id, [k]: v });
  const at = o.transform;
  const line = (label, k, d) => {
    const row = [h("label", {}, label), vector(at[k], set(k), `t.${k}`)];
    return row;
  };
  const material = o.kind === "mesh" && [h("label", {}, "Material"), h("select", { onchange: (e) => act({ cmd: "update_object", id, material: e.target.value }) },
    h("option", { value: "" }, "None"), Object.keys(S.doc.materials).map((m) => h("option", { value: m, selected: o.material === m }, own(m))))];
  fill(el,
    h("section", {}, h("h2", {}, S.objects.length > 1 ? t`${S.objects.length} objects, last: ${o.name}` : own(o.name)),
      h("div.fields", {}, o.attach ? attached(id, o.attach) : line("Position", "position"), line("Rotation", "rotation"), line("Scale", "scale"), material, extras(id, o))),
    S.view.errors?.[id] && h("div.problem", {}, S.view.errors[id]),
    ["mesh", "group"].includes(o.kind) && physics(id, o),
    o.kind === "mesh" && recipe(id, o));
}
export const BODIES = [["fixed", "None", "It stays, or follows its keys, and others bump into it"], ["solid", "Solid", "It falls, rolls and piles up"], ["cloth", "Cloth", "It hangs, folds and blows in the wind"],
  ["liquid", "Liquid", "It flows; from water to paste"], ["ghost", "Ghost", "Nothing touches it"]];
const HOLDS = [["", "Nothing"], ["top", "Top edge"], ["left", "Left edge"], ["right", "Right edge"], ["front", "Front edge"], ["back", "Back edge"], ["corners", "Corners"]];
/** What it takes to break a thing: metres of fall. */
const BREAKS = [["", "Never"], ["0.2", "Like glass"], ["0.5", "Like a pot"], ["3", "Like a brick"]];
export const physicsTime = { play() {}, freeze() {} };
function physics(id, o) {
  const p = { body: "fixed", start: 0, density: 0.6, bounce: 0.2, friction: 0.5, velocity: [0, 0, 0], spin: [0, 0, 0], stiffness: 0.3, viscosity: 0, pour: 0, detail: 1, ...o.physics };
  const ids = S.objects.filter((k) => ["mesh", "group"].includes(object(k).kind)), panel = $("#right");
  const command = (set) => ({ cmd: "physics", ids, set }), set = (x) => act(command(x), "Physics");
  const range = (label, k, max, tip, min = 0) => { const i = h("input", { type: "range", min, max, step: (max - min) / 100, value: p[k] }); return [h("label", { title: tip }, label), live(panel, "Physics", i, () => command({ [k]: +i.value }), refresh)]; };
  const num = (label, k, tip) => [h("label", { title: tip }, label), number(p[k], (v) => typeof v === "number" && set({ [k]: v }), { key: `p.${k}` })];
  const three = (label, k, tip) => [h("label", { title: tip }, label), vector(p[k], (v) => set({ [k]: v }), `p.${k}`)];
  const pick = (label, all, now, use, tip = "") => [h("label", { title: tip }, label), h("select", { onchange: (e) => use(e.target.value) }, all.map(([v, n, tip]) => h("option", { value: v, selected: v === now, title: tip ?? "" }, n)))];
  const breaks = p.breaks ? String(p.breaks) : "", acts = ["solid", "cloth", "liquid"].includes(p.body), held = typeof p.pin === "string" ? p.pin : p.pin ? "part" : "";
  return h("section", {}, h("h2", {}, "Physics"), h("div.fields", {},
    pick("Behaves as", BODIES.filter(([b]) => o.kind === "mesh" || ["fixed", "solid"].includes(b)), p.body, (body) => set({ body })),
    p.body === "solid" && [num("Weight", "density", "Compared with water: wood 0.6, stone 2.5, steel 7.8"), range("Bounce", "bounce", 1, "0 lands dead, 0.9 is a rubber ball"), three("Speed", "velocity", "Metres per second when it lets go"), three("Spin", "spin", "Degrees per second when it lets go")],
    ["fixed", "solid"].includes(p.body) && pick("Breaks", [...BREAKS, ...(BREAKS.some(([b]) => b === breaks) ? [] : [[breaks, t`After ${breaks} m`]])], breaks, (b) => set({ body: p.body, breaks: +b || null }), "When it falls from high enough, or something hits it as hard"),
    p.body === "cloth" && [pick("Held at", [...HOLDS, ...(held === "part" ? [["part", "A chosen part"]] : [])], held, (pin) => set({ pin: pin || null })), range("Stiffness", "stiffness", 1, "0 silk, 0.3 cotton, 1 leather")],
    p.body === "liquid" && [range("Thickness", "viscosity", 1, "0 water, 0.2 oil, 0.6 honey, 1 paste"), num("Pours for", "pour", "Seconds that it keeps coming out of its shape, like a tap; 0: it is there once"), three("Speed", "velocity", "Metres per second when it lets go")],
    !["liquid", "ghost"].includes(p.body) && range("Friction", "friction", 1, "0 ice, 1 rubber"),
    (["cloth", "liquid"].includes(p.body) || breaks) && range("Detail", "detail", 3, "More looks finer and takes longer", 0.3),
    (acts || breaks) && [acts && num("Starts at", "start", "Second at which it lets go"),
      h("div.wide.actions", {}, h("button", { title: "From the beginning", onclick: () => physicsTime.play() }, "Play"),
        h("button", { disabled: S.time === null, title: S.time === null ? "Go to a time of the timeline first" : "Make it an ordinary object as it is at this time", onclick: () => physicsTime.freeze(ids.filter((k) => object(k).physics)) }, "Keep as it is now"))]));
}
/** An attached part has an offset instead of a position. */
function attached(id, a) {
  const place = (offset) => act({ cmd: "place", id, at: a.at, to: a.to, offset, axes: a.axes }, "Offset");
  return [h("label", {}, "Attached"), h("div.pick", {}, h("span.name", { title: t`${a.at} stays on ${a.to.at} of ${a.to.object}` }, t`${a.at} on ${S.doc.objects[a.to.object]?.name ?? a.to.object} (${a.to.at})`), h("button", { title: "Let go and keep the place", onclick: () => act({ cmd: "update_object", id, detach: true }, "Detach") }, "detach")),
    h("label", {}, "Offset"), vector(a.offset, place, "t.offset")];
}
const EFFECTS = ["fire", "smoke", "steam", "explosion", "sparks", "fireworks", "rain", "snow", "dust", "confetti"];
function extras(id, o) {
  if (o.kind === "light") {
    const l = Object.fromEntries(["light", "color", "intensity", "angle", "softness"].map((k) => [k, o[k]])), set = (x) => act({ cmd: "update_object", id, light: { ...l, ...x } });
    return [h("label", {}, "Type"), h("select", { onchange: (e) => set({ light: e.target.value }) }, ["sun", "point", "spot"].map((k) => h("option", { value: k, selected: l.light === k }, title(k)))),
      h("label", {}, "Colour"), h("input", { type: "color", value: l.color, onchange: (e) => set({ color: e.target.value }) }),
      h("label", {}, "Intensity"), number(l.intensity, (v) => typeof v === "number" && set({ intensity: v }), { key: "intensity" }),
      l.light !== "point" && [h("label", {}, "Soft shadow"), number(l.softness, (v) => typeof v === "number" && set({ softness: v }), { key: "softness" })],
      l.light === "spot" && [h("label", {}, "Cone angle"), number(l.angle, (v) => typeof v === "number" && set({ angle: v }), { key: "angle" })]];
  }
  if (o.kind === "effect") {
    const panel = $("#right"), e = Object.fromEntries(["effect", "size", "amount", "speed", "color", "start", "duration"].map((k) => [k, o[k]]));
    const command = (x) => ({ cmd: "update_object", id, effect: { ...e, ...x } }), set = (x) => act(command(x), "Effect");
    const range = (label, k, min, max) => { const i = h("input", { type: "range", min, max, step: 0.01, value: e[k] }); return [h("label", {}, label), live(panel, "Effect", i, () => command({ [k]: +i.value }), refresh)]; };
    const num = (label, k, tip) => [h("label", { title: tip }, label), number(e[k], (v) => set({ [k]: v ?? 0 }), { key: `e.${k}` })];
    // The renderer knows the natural size and colours.
    const size = e.size ?? S.view.effects?.find((x) => x.id === id)?.size ?? [1, 1, 1], color = h("input", { type: "color", value: e.color ?? "#ffffff" });
    return [h("label", {}, "Type"), h("select", { onchange: (x) => set({ effect: x.target.value, size: null, color: null }) }, EFFECTS.map((k) => h("option", { value: k, selected: e.effect === k }, title(k)))),
      h("label", { title: "Width, depth and height in metres" }, "Size"), vector(size, (size) => set({ size }), "e.size"),
      range("Amount", "amount", 0, 5), range("Pace", "speed", 0.1, 3),
      h("label", {}, "Colour"), live(panel, "Effect", color, () => command({ color: color.value }), refresh),
      num("Starts at", "start", "Second of the timeline at which it begins; 0: it is going already"), e.effect !== "explosion" && num("Lasts", "duration", "Seconds; 0: for ever"),
      e.color && h("div.wide.actions", {}, h("button", { onclick: () => set({ color: null }) }, "Natural colour"))];
  }
  if (o.kind === "camera") {
    const set = (x) => act({ cmd: "update_object", id, camera: { fov: o.fov, aperture: o.aperture, focus: o.focus ?? null, ...x } }), num = (label, k, hint) => [h("label", { title: hint }, label), number(o[k], (v) => set({ [k]: v ?? (k === "focus" ? null : 0) }), { key: k, placeholder: "auto" })];
    return [num("Field of view", "fov", "Degrees, vertical"), num("Blur", "aperture", "0 is sharp, 0.5 subtle, 2 strong"), num("Focus at", "focus", "Distance in metres that is sharp"),
      h("div.wide.actions", {}, h("button", { onclick: () => seeThrough.run(S.eye === id ? "" : id) }, S.eye === id ? "Leave camera" : "Look through"))];
  }
}
function environment() {
  const e = S.doc.environment, panel = $("#right");
  const send = (input, value) => live(panel, "Environment", input, () => ({ cmd: "set_environment", set: value() }), refresh);
  const color = (label, k) => { const i = h("input", { type: "color", value: e[k] }); return [h("label", {}, label), send(i, () => ({ [k]: i.value }))]; };
  const range = (label, k, max, min = 0) => { const i = h("input", { type: "range", min, max, step: (max - min) / 200, value: e[k] }); return [h("label", {}, label), send(i, () => ({ [k]: +i.value }))]; };
  const sky = e.background === "sky", back = h("input", { type: "checkbox", checked: sky, onchange: (x) => act({ cmd: "set_environment", set: { background: x.target.checked ? "sky" : "#25272a" } }, "Background") });
  return h("section", {}, h("h2", {}, "Light and atmosphere"), h("div.fields", {},
    h("label", {}, "Preset"), h("select", { onchange: (x) => x.target.value && act({ cmd: "set_environment", set: { preset: x.target.value } }, t`Light: ${t(nice(x.target.value))}`) }, h("option", { value: "" }, "Choose…"), Object.keys(S.ops.environments).map((n) => h("option", { value: n }, nice(n)))),
    color("Sun", "sun_color"), range("Sun power", "sun_intensity", 10), range("Sun height", "sun_elevation", 90, -5), range("Sun turn", "sun_azimuth", 180, -180), range("Soft shadow", "sun_softness", 1),
    color("Sky", "sky"), color("Horizon", "horizon"), color("Ground", "ground"), range("Sky light", "intensity", 3),
    h("label", {}, "Show sky"), back, !sky && color("Background", "background"),
    range("Exposure", "exposure", 3), range("Haze", "fog", 0.05), range("Glow", "bloom", 1), range("Corner shade", "ao", 1),
    range("Gravity", "gravity", 20), h("label", { title: "Moves cloth, smoke, flames, rain and snow: metres per second along x, y and z" }, "Wind"), vector(e.wind, (wind) => act({ cmd: "set_environment", set: { wind } }, "Wind"), "env.wind")));
}

/** Steps in the order they happen; side branches are indented under the step that uses them. */
function order(o) {
  const by = new Map(o.nodes.map((n) => [n.id, n])), out = [], seen = new Set();
  const walk = (id, depth) => {
    const n = by.get(id);
    if (!n || seen.has(id)) return;
    seen.add(id);
    const [first, ...rest] = n.inputs ?? [];
    walk(first, depth);
    rest.forEach((r) => walk(r, depth + 1));
    out.push([n, depth]);
  };
  walk(o.output, 0);
  o.nodes.filter((n) => !seen.has(n.id)).forEach((n) => { if (!seen.has(n.id)) { const at = out.length; walk(n.id, 0); out.slice(at).forEach((x) => (x[2] = true)); } });
  return out;
}
export const seeThrough = { run: () => {} };
export const openPalette = { show: () => {} };
function recipe(id, o) {
  return h("section", {}, h("h2", {}, "Recipe", h("button", { title: "Add a step", onclick: () => openPalette.show() }, "+")),
    order(o).map(([n, depth, loose]) => {
      const on = S.step === n.id, info = S.ops.ops[n.op];
      const el = h("div.step", { style: `--d:${depth}` },
        h("div.row", { title: loose ? "Not connected to the result" : info?.doc, onclick: () => { S.step = on ? null : n.id; refresh(); } },
          h("span.name", {}, title(n.op), " ", h("span.id", {}, own(n.id === `${n.op}1` ? "" : n.id)), loose && h("span.id", {}, " unused")),
          !info?.generator && h("button.quiet", { title: "Switch this step on or off", onclick: (e) => { e.stopPropagation(); act({ cmd: "update_node", object: id, node: n.id, set: { enabled: n.enabled === false } }); } }, n.enabled === false ? "on" : "off"),
          h("button.quiet", { title: "Remove this step", onclick: (e) => { e.stopPropagation(); act({ cmd: "remove_node", object: id, node: n.id }); } }, "remove")),
        on && info && form(id, o, n, info));
      el.classList.toggle("on", on);
      el.classList.toggle("off", n.enabled === false);
      return el;
    }));
}

const ref = (p) => (p?.$ref ? S.ops.defs[p.$ref.split("/").pop()] : p);
function shape(p) {
  const any = p.anyOf?.find((x) => x.type !== "null");
  const s = ref(any ?? p) ?? {};
  const values = s.enum ?? s.oneOf?.map((x) => x.const).filter((x) => x !== undefined);
  const type = [s.type].flat().find((t) => t !== "null");
  const isSelect = (any ?? p).$ref?.endsWith("/Select");
  return { s, type, values: values?.length ? values : null, isSelect };
}
function form(id, o, n, info) {
  const set = (k) => (v) => act({ cmd: "update_node", object: id, node: n.id, set: { [k]: v } }, `${title(n.id)} ${t(title(k)).toLowerCase()}`);
  const fields = Object.entries(info.properties).map(([k, p]) => {
    const { s, type, values, isSelect } = shape(p), v = n[k], d = p.default, key = `${n.id}.${k}`, tip = p.description ?? s.description;
    const name = title(k).replace(/^\w+$/, (x) => x);
    if (isSelect) return [h("label", { title: tip }, name), selection(v, set(k))];
    if (values) return [h("label", { title: tip }, name), h("select", { "data-key": key, onchange: (e) => set(k)(e.target.value) }, values.map((x) => h("option", { value: x, selected: (v ?? d) === x }, title(x))))];
    if (type === "boolean") return [h("label", { title: tip }, name), h("input", { type: "checkbox", checked: v ?? d ?? false, "data-key": key, onchange: (e) => set(k)(e.target.checked) })];
    if (type === "number" || type === "integer") {
      const get = () => v ?? d;
      get.integer = type === "integer";
      return [scrub(name, get, (x) => [{ cmd: "update_node", object: id, node: n.id, set: { [k]: x } }], tip), number(v, set(k), { key, placeholder: d ?? "auto" })];
    }
    if (type === "array" && s.maxItems <= 3 && /number|integer/.test(shape(s.items).type)) return [h("label", { title: tip }, name), vector(v, set(k), key, s.maxItems, d ?? [])];
    if (type === "string") return [h("label", { title: tip }, name), text(k, v ?? "", set(k), key)];
    const area = h("textarea.wide", { value: v === undefined ? "" : JSON.stringify(v), "data-key": key, spellcheck: false, title: tip ?? "" });
    area.onchange = () => { try { area.classList.remove("bad"); set(k)(area.value.trim() ? JSON.parse(area.value) : null); } catch { area.classList.add("bad"); } };
    return [h("label.wide", { title: tip }, name), area];
  });
  const inputs = info.generator ? null : [h("label", { title: "Steps this one works on, separated by commas" }, "Input"), text("inputs", (n.inputs ?? []).join(", "), (v) => set("inputs")((v ?? "").split(",").map((x) => x.trim()).filter(Boolean)), `${n.id}.inputs`)];
  return h("div.fields", {}, h("p.doc", {}, info.doc), fields, (n.inputs?.length > 1 || info.properties.mode) && inputs);
}
function text(k, value, set, key) {
  const suggestions = k === "material" ? Object.keys(S.doc.materials) : k === "object" ? Object.keys(S.doc.objects) : null;
  if (suggestions) return h("select", { "data-key": key, onchange: (e) => set(e.target.value) }, suggestions.map((x) => h("option", { value: x, selected: x === value }, own(x))));
  const i = h("input", { type: "text", value, "data-key": key, spellcheck: false });
  i.onkeydown = (e) => e.key === "Enter" && i.blur();
  i.onchange = () => set(i.value.trim() || null);
  return i;
}
const brief = (v) => (!v || !Object.keys(v).length ? "" : Object.entries(v).filter(([, x]) => x !== null && x !== false).map(([k, x]) => (x === true ? k : `${k}: ${typeof x === "string" ? x : JSON.stringify(x)}`)).join(", "));
/** A selection reads "tag: extrude1.cap, rim" and can be typed that way or taken from the view. */
function selection(v, set) {
  const i = h("input", { type: "text", value: brief(v), placeholder: "everything", title: "tag: name, side: top, rim, sharper_than: 30, faces: [1,2]", spellcheck: false });
  i.onkeydown = (e) => e.key === "Enter" && i.blur();
  i.onchange = () => {
    const out = {};
    try {
      for (const part of i.value.split(/,(?![^[]*\])/).map((x) => x.trim()).filter(Boolean)) {
        const [k, ...r] = part.split(":"), raw = r.join(":").trim();
        out[k.trim()] = raw === "" ? true : /^[-\d[]/.test(raw) ? JSON.parse(raw) : raw;
      }
      i.classList.remove("bad");
      set(out);
    } catch { i.classList.add("bad"); }
  };
  return h("div.pick", {}, i, S.part && h("button", { title: "Use what is selected in the view", onclick: () => set(S.part.select) }, "use selection"));
}

export function start() {
  $("#params [data-add]").onclick = newParam;
  $("#materials [data-add]").onclick = newMaterial;
  drop($("#objects .list"), "");
  $("#objects .list").onclick = (e) => e.target.matches(".list") && select([]);
  onSync(() => { tree(); params(); materials(); inspector(); });
}
