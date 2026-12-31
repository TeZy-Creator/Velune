// The library: pieces and materials to click, or to drag to where they belong. And the examples of an empty project.
import { $, h, S, t, lang, post, act, apply, attempt, toast, sync, onSync, object, isMesh, select, family } from "./state.js";
import * as view from "./view.js";

const KINDS = [["furniture", "Furniture"], ["things", "Things"], ["effects", "Effects"], ["nature", "Nature"], ["outdoors", "Outdoors"], ["characters", "Characters"]];
const EXAMPLES = [["cafe", "Café"], ["room", "Living room"], ["breakfast", "Breakfast, with honey"], ["courtyard", "Courtyard with a tap"], ["campfire", "Campfire by night"], ["village", "Village from the library"], ["walker", "Walker"], ["gears", "Gears"], ["tank", "Water tank"]];
const title = (s) => s.replace(/_/g, " ").replace(/^./, (c) => c.toUpperCase());
const el = $("#library");
export const nameOf = (p) => (lang === "es" ? p.es : p.name);

/** Puts a piece where the pointer is, or in the middle of the view next to what is already there. */
export const addPiece = (p, hit) => attempt(async () => {
  const first = !Object.keys(S.doc.objects).length, name = nameOf(p), taken = Object.values(S.doc.objects).map((o) => o.transform.position);
  let [x, y, z] = hit?.point ?? (first ? [0, 0, 0] : [...view.cursorPoint().slice(0, 2), 0]), turn = 0;
  if (hit && Math.abs(hit.normal[2]) < 0.5) {
    // On a wall: pictures hang there with their back to it, the rest stands on the ground in front.
    if (["picture", "clock"].includes(p.id)) turn = (Math.atan2(hit.normal[0], -hit.normal[1]) * 180) / Math.PI;
    else z = 0;
  }
  const position = [x, y, z].map((v) => +v.toFixed(3));
  if (!hit) while (taken.some((q) => Math.hypot(q[0] - position[0], q[1] - position[1]) < 0.05)) position[0] = +(position[0] + 1).toFixed(3);
  const r = await apply([{ cmd: "add_piece", piece: p.id, name, position, ...(turn ? { rotation: [0, 0, +turn.toFixed(2)] } : {}) }], t`Add ${name}`);
  S.mode = "object";
  if (["push", "sculpt"].includes(S.tool)) S.tool = "move";
  select(r.changed.map((c) => c.replace(/^object:/, "")).find((id) => S.doc.objects[id] && !object(id).parent));
  if (first) view.frame();
});
const paint = (material, ids) => {
  const meshes = ids.flatMap(family).filter((id) => isMesh(id));
  return meshes.length ? act(meshes.map((id) => ({ cmd: "update_object", id, material })), title(material)) : toast("Select an object first, or drag the material onto one.", true);
};

/** What is being dragged; the drop event may not say it before the end. */
let held = null;
const tile = (picture, name, click, drop) => h("button.tile", { title: name, draggable: true, onclick: click, ondragstart: (e) => { held = drop; e.dataTransfer.setData("text/plain", name); e.dataTransfer.effectAllowed = "copy"; }, ondragend: () => (held = null) },
  h("img", { src: picture, alt: "", loading: "lazy", draggable: "false" }), h("span", {}, name));
function fill() {
  const q = $("input", el).value.trim().toLowerCase(), fits = (...names) => names.some((n) => n.toLowerCase().includes(q));
  const part = (name, tiles) => tiles.length > 0 && [h("h2", {}, name), h("div.tiles", {}, tiles)];
  const pieces = (kind) => S.ops.pieces.filter((p) => p.kind === kind && fits(p.name, p.es, p.id)).map((p) => tile(`pieces/${p.id}.webp`, nameOf(p), () => addPiece(p), (e) => addPiece(p, view.placeAt(e))));
  const materials = Object.keys(S.ops.materials).filter((m) => fits(m, title(m), t(title(m)))).map((m) => tile(`materials/${m}.webp`, t(title(m)), () => paint(m, S.objects), (e) => { const id = view.placeAt(e)?.object; return paint(m, id ? [id] : []); }));
  const all = [...KINDS.map(([k, name]) => part(name, pieces(k))), part("Materials", materials)].flat(2).filter(Boolean);
  $(".list", el).replaceChildren(...(all.length ? all : [h("div.note", {}, "Nothing matches.")]));
}
export function toggle() {
  el.hidden = !el.hidden;
  $("#library-open").setAttribute("aria-pressed", String(!el.hidden));
  if (!el.hidden) { if (!$(".tile", el)) fill(); $("input", el).focus(); }
}

export function start() {
  $("#library-open").onclick = toggle;
  $("input", el).oninput = fill;
  $("input", el).onkeydown = (e) => e.key === "Escape" && toggle();
  // All of the scene takes pieces, also where the examples of an empty project cover it.
  const scene = $("main");
  scene.ondragover = (e) => { if (held) { e.preventDefault(); e.dataTransfer.dropEffect = "copy"; } };
  scene.ondrop = (e) => { if (!held) return; e.preventDefault(); held(e); held = null; $("#view").focus(); };
  // A file dropped on the window would replace the page.
  for (const kind of ["dragover", "drop"]) addEventListener(kind, (e) => e.dataTransfer?.types.includes("Files") && e.preventDefault());
  $("#examples").replaceChildren(...EXAMPLES.map(([id, name]) => h("button.tile", { onclick: () => attempt(async () => { await post(`/example/${id}`); select([]); await sync(); view.frame(); }) }, h("img", { src: `examples/${id}.webp`, alt: "" }), h("span", {}, name))));
  onSync(() => ($("#empty").hidden = Object.keys(S.doc.objects).length > 0));
}
