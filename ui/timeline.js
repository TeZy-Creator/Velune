// The timeline: play, scrub, and keys of what is selected. While it is open, every edit of a value is recorded at its time.
import { $, $$, h, S, t, own, api, act, attempt, toast, sync, refresh, onSync, gesture, object, same } from "./state.js";
import * as view from "./view.js";
import { parse, presetMenu } from "./panels.js";

const { player } = view;
const EASES = ["smooth", "linear", "in", "out", "back", "bounce", "elastic", "hold"];
export const MOTIONS = [["spin", "Turn for ever"], ["float", "Hover up and down"], ["swing", "Tilt to both sides"], ["pulse", "Grow and shrink"], ["pop", "Appear by growing"],
  ["drop", "Fall and bounce"], ["slide", "Arrive from the side"], ["type", "Write a text letter by letter"], ["orbit", "Circle the scene, looking at it"]];
export const motionName = (m) => t(m === "type" ? "Write" : m[0].toUpperCase() + m.slice(1));
const el = $("#timeline"), line = () => S.doc.timeline ?? { duration: 0, fps: 30, loop: true, tracks: {} };
const length = () => line().duration || 2, seconds = (t) => `${t.toFixed(2)} s`;
const words = (s) => s.replace(/_/g, " ");

export const toggle = () => attempt(async () => {
  view.hideClip();
  S.key = null;
  S.time = S.time === null ? 0 : null;
  if (S.time === null && S.eye) view.setEye("");
  player.t = S.time ?? 0;
  await sync();
});
const open = () => (S.time === null ? toggle() : null);
/** Goes to a time and shows the scene there for editing. */
async function go(t) {
  view.hideClip();
  S.time = player.t = Math.max(0, Math.min(length(), t));
  await sync();
}
player.stop = () => attempt(() => go(player.t));
export const play = () => attempt(async () => {
  if (player.playing) return player.stop();
  await open();
  if (player.t >= length() - 1e-3) player.t = 0;
  await view.showClip(true);
  paint();
});
export const rewind = () => { if (!player.playing) player.t = 0; };
export const step = (d) => attempt(async () => { await open(); await go((Math.round(player.t * line().fps) + d) / line().fps); });

// ---- editing keys ------------------------------------------------------------------------------

const animate = (target, track, keys) => ({ cmd: "animate", target, keys, ...(track?.repeat ? { repeat: true } : {}) });
/** Records where the selected objects are now, also if they did not move. */
export const setKeys = () => attempt(async () => {
  await open();
  if (!S.objects.length) return toast("Select what to record first.", true);
  const t = +S.time.toFixed(3), out = [], tracks = line().tracks ?? {};
  const put = (target, value) => {
    const track = tracks[target];
    if (track?.value !== undefined) return;
    let at = t, keys = track?.keys ?? [];
    if (track?.repeat && keys.length > 1) {
      // Inside the loop; its end is its beginning.
      const a = keys[0][0], span = keys.at(-1)[0] - a;
      at = +(a + ((((t - a) % span) + span) % span)).toFixed(4);
      if (at - a < 1e-3 || a + span - at < 1e-3) return out.push(animate(target, track, keys.map((k, i) => (i && i < keys.length - 1 ? k : [k[0], value, ...k.slice(2)]))));
    }
    keys = keys.filter((k) => Math.abs(k[0] - at) > 1e-3);
    out.push(animate(target, track, [...keys, [at, value]]));
  };
  for (const id of S.objects) {
    const o = object(id);
    for (const [k, v] of [o.attach ? ["offset", o.attach.offset] : ["position", o.transform.position], ["rotation", o.transform.rotation], ["scale", o.transform.scale]]) {
      const axes = ["x", "y", "z"].map((a, i) => [`${id}.${k}.${a}`, v[i]]).filter(([target]) => tracks[target]);
      axes.length ? axes.forEach((a) => put(...a)) : put(`${id}.${k}`, v);
    }
  }
  if (out.length) await act(out, "Set keys");
});
export const deleteKey = () => {
  const { target, i } = S.key, track = line().tracks[target];
  S.key = null;
  return act(animate(target, track, track.keys.filter((_, k) => k !== i)), "Delete key");
};
export const motion = async (name) => { const start = +(S.time ?? 0).toFixed(3); await open(); await act({ cmd: "motion", ids: S.objects, motion: name, start }, t`Motion: ${motionName(name)}`); await play(); };

// ---- drawing -----------------------------------------------------------------------------------

const left = (t) => `left:${(100 * t) / length()}%`;
const timeAt = (lane, e) => { const r = lane.getBoundingClientRect(), t = ((e.clientX - r.left) / r.width) * length(), fps = line().fps; return Math.max(0, Math.min(length(), Math.round(t * fps) / fps)); };
function paint() {
  $$(".head", el).forEach((x) => (x.style.cssText = left(player.t)));
  const now = $(".now", el), p = $(".play", el), eye = $("[data-eye]", el);
  if (now) now.textContent = `${player.t.toFixed(2)} / ${seconds(length())}`;
  if (p) { p.textContent = player.playing ? "❚❚" : "▶"; p.title = t(player.playing ? "Stop (P)" : "Play (P)"); p.setAttribute("aria-label", p.title); }
  if (eye && eye.value !== S.eye) eye.value = S.eye;
}
player.tick = paint;

/** Scrubbing plays the baked clip by hand; without one (nothing animated yet) only the marker moves. */
function scrubbing(lane, e) {
  if (e.button !== 0) return;
  lane.setPointerCapture(e.pointerId);
  let t = timeAt(lane, e), ready = false;
  const show = () => { if (ready) view.scrub(t); else { player.t = t; paint(); } };
  show();
  if (line().duration > 0) view.showClip(false).then(() => { if (lane.onpointermove) { ready = true; show(); } else if (!player.playing) view.hideClip(); }, (x) => toast(x.message));
  lane.onpointermove = (e) => { t = timeAt(lane, e); show(); };
  lane.onpointerup = lane.onpointercancel = () => { lane.onpointermove = lane.onpointerup = lane.onpointercancel = null; attempt(() => go(t)); };
}
function dragKey(e, target, i) {
  if (e.button !== 0) return;
  e.stopPropagation();
  const dot = e.currentTarget, lane = dot.parentElement, track = line().tracks[target], x0 = e.clientX, live = gesture("Move key");
  let moved = false, t = track.keys[i][0];
  dot.setPointerCapture(e.pointerId);
  dot.onpointermove = (e) => {
    if (!moved && Math.abs(e.clientX - x0) < 3) return;
    moved = true;
    // Keys keep their order: two at one time have no meaning.
    const gap = 1 / line().fps, before = track.keys[i - 1]?.[0] ?? -gap, after = track.keys[i + 1]?.[0] ?? Infinity;
    t = +Math.max(before + gap, Math.min(after - gap, timeAt(lane, e))).toFixed(4);
    dot.style.cssText = left(t);
  };
  dot.onpointerup = dot.onpointercancel = async () => {
    dot.onpointermove = dot.onpointerup = dot.onpointercancel = null;
    S.key = { target, i };
    if (moved) { live.send([animate(target, track, track.keys.map((k, n) => (n === i ? [t, ...k.slice(1)] : k)))]); await live.end(); }
    attempt(() => go(t));
  };
}
function row(target, track) {
  const owner = target.split(/[./]/)[0], name = S.objects.length === 1 && owner === S.objects[0] ? target.slice(owner.length + 1) : target;
  const lane = h("div.lane", {}, h("div.head", { style: left(player.t) }), track.value !== undefined
    ? h("div.formula", { title: JSON.stringify(track.value) }, [track.value].flat().join("   "))
    : track.keys.map((k, i) => h("button", { className: `key${same(S.key, { target, i }) ? " on" : ""}`, style: left(k[0]), title: `${seconds(k[0])}: ${JSON.stringify(k[1])}${i ? `, ${t(k[2] ?? "smooth")}` : ""}`, "aria-label": t`Key at ${seconds(k[0])}`,
      onpointerdown: (e) => dragKey(e, target, i), onkeydown: (e) => { if (e.key === "Enter") { S.key = { target, i }; attempt(() => go(k[0])); } } })));
  return h("div.track", {}, h("span", { title: target }, h("b", {}, words(name).replace(/[./]/g, "  ")), h("button", { title: "Remove this animation", onclick: () => { S.key = null; act({ cmd: "animate", target }, "Remove animation"); } }, "remove")), lane);
}
function draw() {
  $("#animate").setAttribute("aria-pressed", String(S.time !== null));
  el.hidden = S.time === null;
  if (el.hidden || (el.contains(document.activeElement) && document.activeElement.matches("input[type=text]"))) return;
  const { fps, loop, tracks = {} } = line(), top = $(".tracks", el)?.scrollTop ?? 0;
  if (S.key && !tracks[S.key.target]?.keys?.[S.key.i]) S.key = null;
  const mine = Object.entries(tracks).filter(([k]) => S.objects.includes(k.split(/[./]/)[0]));
  const rows = mine.length || S.objects.length ? mine : Object.entries(tracks);
  const field = (label, value, set) => h("label", {}, label, h("input", { type: "text", value, onkeydown: (e) => e.key === "Enter" && e.target.blur(), onchange: (e) => { const v = parse(e.target.value); if (typeof v === "number") act({ cmd: "set_timeline", ...set(v) }, label); else e.target.value = value; } }));
  const cameras = Object.entries(S.doc.objects).filter(([, o]) => o.kind === "camera"), key = S.key && tracks[S.key.target].keys[S.key.i];
  const every = [0.1, 0.25, 0.5, 1, 2, 5, 10, 30, 60, 300].find((s) => length() / s <= 24) ?? 600;
  const ticks = Array.from({ length: Math.floor(length() / every + 1e-6) + 1 }, (_, i) => h("i", { style: left(i * every) }, h("span", {}, +(i * every).toFixed(2))));
  const ruler = h("div.lane", { onpointerdown: (e) => scrubbing(ruler, e) }, ticks, h("div.head"));
  el.replaceChildren(
    h("div.bar", {}, h("button.play", { onclick: play }), h("span.now"),
      h("button", { title: "Record where the selection is now (K)", disabled: !S.objects.length, onclick: setKeys }, "Set key"),
      h("button", { title: "Ready-made movements for the selection", disabled: !S.objects.length, onclick: (e) => presetMenu.show(e.currentTarget, MOTIONS.map(([m, note]) => [[motionName(m)], () => motion(m), note])) }, "Motion"),
      key && S.key.i > 0 && h("label", { title: "How the value arrives at the selected key" }, "Arrives", h("select", { onchange: (e) => act(animate(S.key.target, tracks[S.key.target], tracks[S.key.target].keys.map((k, i) => (i === S.key.i ? [k[0], k[1], e.target.value] : k))), "Easing") }, EASES.map((x) => h("option", { value: x, selected: x === (key[2] ?? "smooth") }, x)))),
      key && h("button", { onclick: deleteKey }, "Delete key"),
      h("span.grow"),
      cameras.length > 0 && h("label", {}, "View", h("select", { "data-eye": "", onchange: (e) => { view.setEye(e.target.value); e.target.blur(); refresh(); } }, h("option", { value: "" }, "free"), cameras.map(([id, o]) => h("option", { value: id }, own(o.name))))),
      field("Length", +length().toFixed(2), (duration) => ({ duration })), field("Fps", fps, (v) => ({ fps: Math.round(v) })),
      h("label", {}, h("input", { type: "checkbox", checked: loop, onchange: (e) => act({ cmd: "set_timeline", loop: e.target.checked }, "Loop") }), "Loop")),
    h("div.tracks", {}, h("div.track.ruler", {}, h("span"), ruler), rows.length ? rows.map(([k, t]) => row(k, t))
      : h("div.note", {}, S.objects.length ? "Go to a time and move, turn or change this: it is recorded there. Or choose a ready-made motion." : "Nothing moves yet. Select an object, go to a time and change it.")));
  $(".tracks", el).scrollTop = top;
  paint();
}

export async function video(askPath) {
  if (!line().duration) return toast("Nothing is animated yet.", true);
  const d = $("#ask"), pick = (label, options) => { const s = h("select", {}, options.map(([v, n]) => h("option", { value: v }, n))); return [s, [h("label", {}, label), s]]; };
  const cameras = Object.entries(S.doc.objects).filter(([, o]) => o.kind === "camera").map(([id, o]) => [id, own(o.name)]);
  const [size, a] = pick("Size", [["1280x720", "1280 × 720"], ["1920x1080", "1920 × 1080"], ["2560x1440", "2560 × 1440"], ["1080x1920", "1080 × 1920, upright"], ["1080x1080", "1080 × 1080, square"]]);
  const [camera, b] = pick("Camera", [...cameras, ["", "The view as it is now"]]);
  const [fps, c] = pick("Frames per second", [...new Set([line().fps, 24, 30, 60])].map((f) => [f, String(f)]));
  const go = async () => {
    d.close();
    const path = await askPath("video");
    if (!path) return;
    const [width, height] = size.value.split("x").map(Number), v = view.viewpoint();
    toast("Rendering the video. You can keep working.", true);
    await attempt(async () => {
      const r = await api("export", { path, overwrite: true, width, height, fps: +fps.value, ...(camera.value ? { camera: camera.value } : { eye: v.position, target: v.look_at, fov: v.camera.fov }) });
      toast(t`Video saved: ${r.frames} pictures, ${(r.bytes / 1e6).toFixed(1)} MB, in ${r.seconds_needed} s`, true);
    });
  };
  d.replaceChildren(h("h3", {}, "Export video"), h("div.fields", {}, a, b, c), h("p"), h("div.actions", {}, h("button", { onclick: () => d.close() }, "Cancel"), h("button.go", { onclick: go }, "Export")));
  d.onclose = null;
  d.showModal();
}

export function start() {
  $("#animate").onclick = toggle;
  onSync(() => {
    draw();
    // Somebody (an agent, say) changed the project while it plays: go on with the new version.
    if (player.on && view.stale()) attempt(() => view.showClip(player.playing));
  });
}
