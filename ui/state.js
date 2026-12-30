// Shared state and the connection to the Velune core. The core owns the document; the UI only mirrors it.
import ES from "./es.js";

export const lang = localStorage.lang ?? (navigator.language.startsWith("es") ? "es" : "en");
/** Text of the UI in the person's language: t("Undo") or t`Delete ${name}`. What has no translation stays as it is. */
export function t(text, ...values) {
  const key = Array.isArray(text) ? text.join("{}") : text;
  if (lang !== "es" || typeof key !== "string") return values.length ? String.raw({ raw: text }, ...values) : key;
  // Messages of the core have their numbers and names inside: "3 faces have no area".
  if (!values.length && !(key in ES)) values = key.match(INSIDE) ?? [];
  const found = ES[key] ?? ES[key.replace(INSIDE, "{}")];
  return found === undefined ? (Array.isArray(text) ? String.raw({ raw: text }, ...values) : key) : found.replace(/{}/g, () => values.shift());
}
const INSIDE = /'[^']*'|\[[^\]]*\]|\d+(\.\d+)?/g;
export const $ = (q, el = document) => el.querySelector(q);
export const $$ = (q, el = document) => [...el.querySelectorAll(q)];

/** A name somebody gave: shown as it is, never translated. */
export const own = (name) => document.createTextNode(name);
/** Small DOM builder: h("div.cls", {onclick, title}, ...children) */
export function h(tag, props = {}, ...children) {
  const [name, ...cls] = tag.split(".");
  const el = document.createElement(name || "div");
  if (cls.length) el.className = cls.join(" ");
  for (const [k, v] of Object.entries(props)) {
    if (v === undefined || v === null || v === false) continue;
    if (["title", "placeholder", "aria-label"].includes(k)) el.setAttribute(k, t(v));
    else if (k.startsWith("on")) el[k] = v;
    else if (k in el && k !== "list" && k !== "style") el[k] = v;
    else el.setAttribute(k, v === true ? "" : v);
  }
  el.append(...children.flat(Infinity).filter((c) => c !== null && c !== undefined && c !== false).map((c) => t(c)));
  return el;
}

// The token arrives in the URL fragment, which browsers never send anywhere.
if (location.hash.length > 1) {
  sessionStorage.token = location.hash.slice(1);
  history.replaceState(null, "", "/");
}

export const S = {
  rev: 0,
  doc: { objects: {}, materials: {}, params: {}, environment: {} },
  history: { done: [], undone: [], proposals: [] },
  policy: {}, file: null, unsaved: false,
  ops: { ops: {}, defs: {} },
  /** World matrix etc. of what is drawn, by object id. */
  view: { objects: [], errors: {} },
  mode: "object", tool: "move",
  objects: [],                // selected object ids, the last one is primary
  part: null,                 // { select, faces, edges, verts } within the primary object
  step: null,                 // recipe step shown in the inspector
  preview: null,              // proposal id shown instead of the document
  time: null,                 // second of the animation that is shown and edited; null: the scene at rest
  key: null,                  // { target, i }: key selected in the timeline
  eye: "",                    // camera object looked through
};

export const primary = () => S.objects.at(-1);
export const object = (id = primary()) => S.doc.objects[id];
/** An object and everything that hangs on it. */
export const family = (id) => [id, ...Object.keys(S.doc.objects).filter((k) => S.doc.objects[k].parent === id).flatMap(family)];
export const isMesh = (id = primary()) => object(id)?.kind === "mesh";

export async function request(path, body, method = "POST") {
  // Physics can take seconds: say so instead of standing still.
  const slow = /^\/(clip|api\/(document|view|open))$/.test(path) && setTimeout(() => toast("Working out the movement…", true), 700);
  const r = await fetch(path, {
    method, headers: { Authorization: `Bearer ${sessionStorage.token}`, "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  }).finally(() => clearTimeout(slow));
  return r;
}

export async function post(path, body) {
  const r = await request(path, body);
  const v = await r.json();
  if (!r.ok) throw new Error(v.error || r.statusText);
  return v;
}
export const get = async (path) => (await request(path, undefined, "GET"));
export const api = (method, params) => post(`/api/${method}`, params ?? null);

let toastTimer;
export function toast(text, info = false) {
  const box = $("#toast");
  box.textContent = t(text);
  box.classList.toggle("info", info);
  box.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (box.hidden = true), info ? 3500 : 9000);
}

/** Runs something that may be refused and shows why instead of failing silently. */
export async function attempt(f) {
  try { return await f(); } catch (e) { toast(e.message); return null; }
}

const listeners = [];
export const onSync = (f) => listeners.push(f);
/** Tells every part of the UI that state changed (selection, tool or document). */
export const refresh = () => listeners.forEach((f) => f());

let syncing = null, again = false;
/** Revision of the document that S.doc holds, if it is the scene at rest. */
let known = null;
/** Puts the changed objects into the known ones. Objects that stay the same stay the same JS objects. */
function merge({ document: doc, gone }) {
  if (!gone) return doc;
  const objects = { ...S.doc.objects };
  gone.forEach((id) => delete objects[id]);
  const grown = Object.keys(doc.objects).some((id) => !(id in objects));
  Object.assign(objects, doc.objects);
  return { ...doc, objects: grown ? Object.fromEntries(Object.entries(objects).sort(([a], [b]) => (a < b ? -1 : 1))) : objects };
}
/** Fetches document and view. Calls during a running sync are folded into one more. */
export function sync(load) {
  if (load) sync.load = load;
  if (syncing) { again = true; return syncing; }
  return (syncing = (async () => {
    do {
      again = false;
      const time = S.time;
      const d = await api("document", time === null ? (known === null ? null : { since: known }) : { time });
      known = time === null ? d.rev : null;
      Object.assign(S, { rev: d.rev, doc: merge(d), history: d.history, policy: d.policy, file: d.file, unsaved: d.unsaved });
      if (S.preview && !S.history.proposals.some((p) => p.id === S.preview)) S.preview = null;
      const view = await api("view", S.preview ? { proposal: S.preview } : time === null ? null : { time });
      if (S.time !== time) { again = true; continue; }
      if (!(await sync.load(view))) { again = true; continue; }
      S.view = view;
      S.objects = S.objects.filter((id) => S.doc.objects[id]);
      if (!S.objects.length) S.part = null;
      if (S.part && !isMesh()) S.part = null;
      if (S.part) await resolvePart();
      refresh();
    } while (again);
  })().finally(() => (syncing = null)));
}
/** Syncs unless this revision is on screen already: a change is announced twice, by its answer and by the events. */
export async function catchUp(rev) {
  await syncing?.catch(() => {});
  if (!(S.rev >= rev)) await sync();
}

const PLACE = ["cmd", "id", "position", "rotation", "scale", "look_at", "light", "camera", "effect", "visible"];
/** Whether a command only changes values that can be keyed. */
const keyable = (c) => ["transform_objects", "set_environment"].includes(c.cmd) || (c.cmd === "set_param" && c.name in S.doc.params)
  || (c.cmd === "update_object" && Object.keys(c).every((k) => PLACE.includes(k)) && Object.entries(c.effect ?? {}).every(([k, v]) => same(v ?? null, S.doc.objects[c.id][k] ?? null) || (v !== null && ["amount", "size", "color"].includes(k))))
  || (c.cmd === "update_node" && !("inputs" in c.set || "strokes" in c.set || "enabled" in c.set || Object.values(c.set).includes(null)))
  || (c.cmd === "set_material" && S.doc.materials[c.id] && !["preset", "image", "texture"].some((k) => k in c.set));

/** Applies commands as one transaction. While the timeline is open, changes of values become keys at its time. */
export async function apply(commands, label, gesture) {
  if (S.time !== null && commands.length && commands.every(keyable)) commands = [{ cmd: "pose", t: +S.time.toFixed(3), commands }];
  const r = await api("apply", { commands, label, gesture });
  await catchUp(r.rev);
  return r;
}
export const act = (commands, label) => attempt(() => apply([commands].flat(), label));

/** For drags: sends the newest state as soon as the previous one is done. All of it is one undo step. */
export function gesture(label) {
  const id = crypto.randomUUID();
  let next = null, running = null, failed = null;
  const pump = async () => {
    while (next) {
      const c = next;
      next = null;
      try { await apply(c, label, id); failed = null; } catch (e) { failed = e; }
    }
    running = null;
  };
  return {
    send(commands) { next = commands; running ??= pump(); },
    async end() { await running; if (failed) toast(failed.message); },
  };
}

// ---- selections by meaning ---------------------------------------------------------------------

export function select(ids, add = false) {
  const list = [ids].flat().filter(Boolean);
  S.objects = add ? [...S.objects.filter((i) => !list.includes(i)), ...list.filter((i) => !S.objects.includes(i))] : list;
  S.part = null;
  S.step = null;
  refresh();
}

/** Describes picked faces by a tag if one names exactly them, so the edit survives changes further up. */
export async function describeFaces(id, faces) {
  const [f, o] = await Promise.all([
    api("inspect", { object: id, select: { faces }, limit: 500 }), api("inspect", { object: id })]);
  const common = f.faces.length ? f.faces[0].tags.filter((t) => f.faces.every((x) => x.tags.includes(t))) : [];
  const exact = common.filter((t) => o.tags[t]?.faces === faces.length);
  // The newest step's tag says most about what the person is looking at.
  return exact.length ? { tag: exact.at(-1) } : { faces };
}

/** Finds the faces behind a described selection again after the geometry changed. */
async function resolvePart() {
  const p = S.part;
  if (p.edges || p.verts) return;
  try {
    const r = await api("inspect", { object: primary(), select: p.select, limit: 500 });
    p.faces = r.faces.map((f) => f.face);
    p.info = r.faces;
  } catch { S.part = null; }
}
export async function setPart(part) {
  S.part = part;
  if (part && !part.edges && !part.verts) await resolvePart();
  refresh();
}

export const lastNode = (id = primary()) => {
  const o = object(id);
  return o?.nodes?.find((n) => n.id === o.output);
};
export function freeNodeId(op, id = primary()) {
  const taken = new Set(object(id).nodes.map((n) => n.id));
  for (let i = 1; ; i++) if (!taken.has(op + i)) return op + i;
}
export const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
