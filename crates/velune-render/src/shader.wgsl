struct Light {
    pos_kind: vec4f,   // xyz position, w: 0 sun, 1 point, 2 spot
    dir_range: vec4f,  // sun: towards the light; spot: where it points
    color_outer: vec4f,
    extra: vec4f,      // x: cos of the inner spot angle, y: shadow slot or -1, z: softness
}
struct Globals {
    view_proj: mat4x4f,
    shadow: array<mat4x4f, 3>,
    shadow_rect: array<vec4f, 3>,  // offset, scale in the atlas
    shadow_offset: vec4f,          // normal offset per slot
    eye: vec4f,        // w: 1 when orthographic
    back: vec4f,       // xyz: towards the camera, w: distance to target
    right: vec4f,      // camera axes scaled by the field of view, for the sky
    up: vec4f,
    sky: vec4f,
    horizon: vec4f,
    ground: vec4f,     // w: environment intensity
    background: vec4f, // w: 1 for a flat colour
    sun_dir: vec4f,    // w: 1 when there is a sun
    sun_color: vec4f,
    misc: vec4f,       // light count, encode sRGB, exposure, fog
    viewport: vec4f,   // width, height, 1: tone map here, grid radius
    grid: vec4f,       // grid centre xy, shadow taps, quality 0..2
    lights: array<Light, 16>,
}
struct Object {
    model: mat4x4f,
    normal: mat4x4f,
    color: vec4f,
    color2: vec4f,     // w: clearcoat
    emissive: vec4f,   // w: about the size of the object, metres
    params: vec4f,     // metallic (lines: width in px), roughness, flags, depth pull
    tex: vec4f,        // layer or -1, 1 for an image, repeats per metre, bump
    scale: vec4f,      // xyz of the model matrix, w: transmission
}

const MIRRORED = 1u;
const NO_BACK_TINT = 2u;
const WIRE = 4u;
const DAMP = 8u;
const PI = 3.14159265;

@group(0) @binding(0) var<uniform> g: Globals;
@group(1) @binding(0) var<uniform> o: Object;
@group(1) @binding(1) var<uniform> bones: array<vec4f, 192>;  // three rows each
@group(2) @binding(0) var shadow_map: texture_depth_2d;
@group(2) @binding(1) var shadow_sampler: sampler_comparison;
@group(2) @binding(2) var ao_map: texture_2d<f32>;
@group(2) @binding(3) var linear_sampler: sampler;
@group(2) @binding(4) var patterns: texture_2d_array<f32>;
@group(2) @binding(5) var images: texture_2d_array<f32>;
@group(2) @binding(6) var repeat_sampler: sampler;
@group(3) @binding(0) var behind_map: texture_2d<f32>;  // the scene without liquids
@group(3) @binding(1) var behind_z: texture_2d<f32>;    // its view depth, half size

fn encode(c: vec3f) -> vec3f {
    if g.misc.y == 0.0 { return c; }
    return select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308));
}

// ACES fitted (Stephen Hill). Same as in post.wgsl.
fn tonemap(c: vec3f) -> vec3f {
    let into = mat3x3f(0.59719, 0.07600, 0.02840, 0.35458, 0.90834, 0.13383, 0.04823, 0.01566, 0.83777);
    let out = mat3x3f(1.60475, -0.10208, -0.00327, -0.53108, 1.10813, -0.07276, -0.07367, -0.00605, 1.07602);
    let x = into * (c * 1.5);
    let y = (x * (x + 0.0245786) - 0.000090537) / (x * (0.983729 * x + 0.4329510) + 0.238081);
    return clamp(out * y, vec3f(0.0), vec3f(1.0));
}

fn noise(p: vec2f) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2f(0.06711056, 0.00583715))));
}

// One sRGB step of noise against banding, in the units of the target.
fn finish(c: vec3f, at: vec2f) -> vec3f {
    let n = (noise(at) - 0.5) / 255.0;
    // A linear target: the step is scaled by the slope of the sRGB curve instead of converting there and back.
    if g.misc.y == 0.0 { return max(c + n * (2.1 * sqrt(c) + 0.08), vec3f(0.0)); }
    return encode(c) + n;
}

// Moves a point towards the camera so that overlays win the depth test.
fn pulled(p: vec3f, amount: f32) -> vec3f {
    if g.eye.w != 0.0 { return p + g.back.xyz * g.back.w * amount; }
    return p + (g.eye.xyz - p) * amount;
}

struct Surface {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,  // object space, after scaling
    @location(2) local: vec3f,   // object space, in metres
}

fn unpack_normal(e: vec2f) -> vec3f {
    var n = vec3f(e, 1.0 - abs(e.x) - abs(e.y));
    if n.z < 0.0 {
        n = vec3f((1.0 - abs(n.yx)) * select(vec2f(-1.0), vec2f(1.0), n.xy >= vec2f(0.0)), n.z);
    }
    return normalize(n);
}

@vertex fn vs_mesh(@location(0) pos: vec3f, @location(1) normal: vec2f) -> Surface {
    let world = (o.model * vec4f(pos, 1.0)).xyz;
    var out: Surface;
    out.clip = g.view_proj * vec4f(pulled(world, o.params.w), 1.0);
    out.world = world;
    out.normal = unpack_normal(normal) / o.scale.xyz;
    out.local = pos * o.scale.xyz;
    return out;
}

// The same with bones. The turn from object to world space differs per pixel here, so it travels as two rows.
struct Bent {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) local: vec3f,
    @location(3) r0: vec3f,
    @location(4) r1: vec3f,
    @location(5) damp: f32,
}

// Wet cloth: darker, richer in colour, and it shines.
var<private> damp: f32 = 0.0;

fn bone_row(i: u32, joints: vec4u, w: vec4f) -> vec4f {
    let j = joints * 3u + i;
    return bones[j.x] * w.x + bones[j.y] * w.y + bones[j.z] * w.z + bones[j.w] * w.w;
}

@vertex fn vs_skin(@location(0) pos: vec3f, @location(1) normal: vec2f, @location(2) joints: vec4u, @location(3) weights: vec4f) -> Bent {
    let r0 = bone_row(0u, joints, weights);
    let r1 = bone_row(1u, joints, weights);
    let p = vec4f(pos, 1.0);
    let world = vec3f(dot(r0, p), dot(r1, p), dot(bone_row(2u, joints, weights), p));
    var out: Bent;
    out.clip = g.view_proj * vec4f(pulled(world, o.params.w), 1.0);
    out.world = world;
    out.normal = unpack_normal(normal) / o.scale.xyz;
    out.local = pos * o.scale.xyz;
    out.r0 = normalize(r0.xyz / o.scale.xyz);
    out.r1 = normalize(r1.xyz / o.scale.xyz);
    out.damp = select(0.0, weights.y, (u32(o.params.z) & DAMP) != 0u);
    return out;
}

fn turned(n: vec3f, r0: vec3f, r1: vec3f) -> vec3f {
    return normalize(vec3f(dot(r0, n), dot(r1, n), dot(cross(r0, r1), n)));
}

fn unbent(n: vec3f) -> vec3f {
    return normalize((o.normal * vec4f(n * o.scale.xyz, 0.0)).xyz);
}

@group(0) @binding(0) var<uniform> light_matrix: mat4x4f;

@vertex fn vs_shadow_skin(@location(0) pos: vec3f, @location(2) joints: vec4u, @location(3) weights: vec4f) -> @builtin(position) vec4f {
    let p = vec4f(pos, 1.0);
    let world = vec3f(dot(bone_row(0u, joints, weights), p), dot(bone_row(1u, joints, weights), p), dot(bone_row(2u, joints, weights), p));
    return light_matrix * vec4f(world, 1.0);
}

@vertex fn vs_shadow(@location(0) pos: vec3f) -> @builtin(position) vec4f {
    return light_matrix * o.model * vec4f(pos, 1.0);
}

// Distance along the view, for ambient occlusion.
@fragment fn fs_depth(in: Surface) -> @location(0) vec4f {
    return vec4f(max(dot(g.eye.xyz - in.world, g.back.xyz), 0.001), 0.0, 0.0, 1.0);
}

fn environment(dir: vec3f, rough: f32) -> vec3f {
    if g.grid.w == 0.0 { return mix(g.ground.rgb, mix(g.sky.rgb, g.horizon.rgb, 0.5), clamp(dir.z * 2.0 + 0.5, 0.0, 1.0)) * g.ground.w; }
    let soft = 0.02 + rough * rough;
    var c = mix(g.ground.rgb * 1.4, g.horizon.rgb, smoothstep(-soft - 0.3, 0.02, dir.z));
    c = mix(c, g.sky.rgb * 0.9, smoothstep(0.0, soft + 0.55, dir.z));
    // A soft bright strip, like a studio softbox, gives metals something to reflect.
    let width = 0.1 + rough * 0.8;
    let band = (dir.z - 0.45) / width;
    c += (g.horizon.rgb + 0.25) * exp(-band * band) * (0.2 / width) * (0.7 + 0.3 * dir.x);
    return c * g.ground.w;
}

fn tap(rect: vec4f, uv: vec2f, texel: f32, z: f32) -> f32 {
    let at = rect.xy + clamp(uv, vec2f(texel), vec2f(1.0 - texel)) * rect.zw;
    return textureSampleCompareLevel(shadow_map, shadow_sampler, at, z);
}

fn shadow(slot: i32, world: vec3f, n: vec3f, ndl: f32, softness: f32, dist: f32, frag: vec2f) -> f32 {
    let radius = 1.0 + softness * 9.0;
    var offset = g.shadow_offset[slot] * (1.0 + radius * 0.25);
    if slot > 0 { offset *= dist; }
    let p = g.shadow[slot] * vec4f(world + n * offset * (1.5 - ndl), 1.0);
    if p.w <= 0.0 { return 1.0; }
    let q = p.xyz / p.w;
    let uv = q.xy * vec2f(0.5, -0.5) + 0.5;
    if any(uv < vec2f(0.0)) || any(uv > vec2f(1.0)) || q.z > 1.0 { return 1.0; }
    let rect = g.shadow_rect[slot];
    let texel = 1.0 / (rect.w * f32(textureDimensions(shadow_map).y));
    let taps = i32(g.grid.z);
    if taps <= 1 { return tap(rect, uv, texel, q.z); }
    let a = noise(frag) * 2.0 * PI;
    var dir = vec2f(cos(a), sin(a));
    let reach = radius * texel;
    // Four taps on the rim first: where they agree there is no penumbra to filter.
    let side = vec2f(-dir.y, dir.x);
    let rim = tap(rect, uv + dir * reach, texel, q.z) + tap(rect, uv - dir * reach, texel, q.z)
        + tap(rect, uv + side * reach, texel, q.z) + tap(rect, uv - side * reach, texel, q.z);
    if rim == 0.0 || rim == 4.0 { return rim * 0.25; }
    // The rest on a golden angle spiral.
    let step = mat2x2f(-0.737369, 0.675490, -0.675490, -0.737369);
    var lit = rim;
    for (var i = 0; i < taps; i++) {
        dir = step * dir;
        lit += tap(rect, uv + dir * (sqrt((f32(i) + 0.5) / f32(taps)) * reach), texel, q.z);
    }
    return lit / f32(taps + 4);
}

// One plane of the triplanar mapping.
fn sample_plane(uv: vec2f, dx: vec2f, dy: vec2f) -> vec4f {
    let layer = i32(o.tex.x);
    if o.tex.y != 0.0 { return textureSampleGrad(images, repeat_sampler, uv, layer, dx, dy); }
    return textureSampleGrad(patterns, repeat_sampler, uv, layer, dx, dy);
}

struct Mapped {
    albedo: vec3f,
    normal: vec3f,
    rough: f32,
}

// Textures stick to the object. U is x on top and front faces and y on side faces; V is down z on upright faces.
fn textured(local: vec3f, normal: vec3f, dx: vec3f, dy: vec3f) -> Mapped {
    let n = normalize(normal);
    var w = pow(abs(n), vec3f(6.0));
    w /= w.x + w.y + w.z;
    if g.grid.w == 0.0 {
        w = select(vec3f(0.0, 0.0, 1.0), select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), w.x > w.y), max(w.x, w.y) > w.z);
    }
    let s = o.tex.z;
    let p = local * s;
    var sum = vec4f(0.0);
    var bend = vec3f(0.0);
    var total = 0.0;
    for (var i = 0; i < 3; i++) {
        if w[i] < 0.02 { continue; }
        var u = vec3f(1.0, 0.0, 0.0);
        var v = vec3f(0.0, 0.0, -1.0);
        if i == 0 { u = vec3f(0.0, 1.0, 0.0); }
        if i == 2 { v = vec3f(0.0, -1.0, 0.0); }
        let t = sample_plane(vec2f(dot(p, u), dot(p, v)), vec2f(dot(dx, u), dot(dx, v)) * s, vec2f(dot(dy, u), dot(dy, v)) * s);
        sum += t * w[i];
        total += w[i];
        let xy = t.gb * 2.0 - 1.004;
        bend += (u * xy.x + v * xy.y) / max(sqrt(1.0 - min(dot(xy, xy), 0.9)), 0.3) * w[i];
    }
    sum /= total;
    if o.tex.y != 0.0 { return Mapped(sum.rgb, n, 0.0); }
    return Mapped(mix(o.color.rgb, o.color2.rgb, sum.r), normalize(n + bend / total * o.tex.w), sum.a - 0.502);
}

// How much more a surface reflects towards its edge (Schlick). Rounding can make a cosine larger than one, where `pow` gives no number,
// and bloom would spread that.
fn grazing(cosine: f32) -> f32 {
    return pow(clamp(1.0 - cosine, 0.0, 1.0), 5.0);
}

fn ggx(ndl: f32, ndv: f32, ndh: f32, a2: f32) -> f32 {
    let denom = ndh * ndh * (a2 - 1.0) + 1.0;
    let vis = 0.5 / (ndl * sqrt(ndv * ndv * (1.0 - a2) + a2) + ndv * sqrt(ndl * ndl * (1.0 - a2) + a2));
    return a2 / (PI * denom * denom) * vis;
}

@fragment fn fs_surface(in: Surface, @builtin(front_facing) front_facing: bool) -> @location(0) vec4f {
    return surface(in.clip, in.world, in.normal, in.local, front_facing, false, vec3f(0.0), vec3f(0.0));
}
@fragment fn fs_surface_skin(in: Bent, @builtin(front_facing) front_facing: bool) -> @location(0) vec4f {
    damp = in.damp;
    return surface(in.clip, in.world, in.normal, in.local, front_facing, true, in.r0, in.r1);
}

// Light leaving a surface, before it is put together with what is behind.
struct Lit {
    diffuse: vec3f,
    specular: vec3f,
    albedo: vec3f,
    n: vec3f,
    v: vec3f,
    ndv: f32,
    front: bool,
}

// `wet`: a liquid reflects like water and has no crevices to darken.
fn shade(clip: vec4f, world: vec3f, normal: vec3f, local: vec3f, front_facing: bool, bent: bool, r0: vec3f, r1: vec3f, wet: bool) -> Lit {
    let flags = u32(o.params.z);
    let front = front_facing != ((flags & MIRRORED) != 0u);
    var v = g.back.xyz;
    if g.eye.w == 0.0 { v = normalize(g.eye.xyz - world); }
    let dx = dpdx(local);
    let dy = dpdy(local);

    var albedo = o.color.rgb;
    var rough = o.params.y;
    var local_n = normal + vec3f(0.0, 0.0, 1e-8);
    if o.tex.x >= 0.0 {
        let m = textured(local, local_n, dx, dy);
        albedo = m.albedo;
        rough += m.rough;
        local_n = m.normal;
    }
    albedo *= mix(vec3f(1.0), 0.3 + 0.35 * albedo, damp);
    rough = mix(rough, min(rough, 0.42), damp);
    var n = vec3f(0.0);
    if bent { n = turned(local_n, r0, r1); } else { n = unbent(local_n); }
    if !front { n = -n; }

    let metallic = clamp(o.params.x, 0.0, 1.0);
    rough = clamp(rough, 0.07, 1.0);
    let f0 = mix(vec3f(select(0.04, 0.02, wet)), albedo, metallic);
    let diffuse_color = albedo * (1.0 - metallic);
    let ndv = max(dot(n, v), 1e-4);
    let a2 = rough * rough * rough * rough;
    let coat = o.color2.w;
    let coat_f = coat * (0.04 + 0.96 * grazing(ndv));

    var diffuse = vec3f(0.0);
    var specular = vec3f(0.0);
    for (var i = 0u; i < u32(g.misc.x); i++) {
        let light = g.lights[i];
        var l = light.dir_range.xyz;
        var radiance = light.color_outer.rgb;
        var dist = 1.0;
        if light.pos_kind.w != 0.0 {
            let to = light.pos_kind.xyz - world;
            let d2 = max(dot(to, to), 1e-4);
            dist = sqrt(d2);
            l = to / dist;
            radiance /= d2;
            if light.dir_range.w > 0.0 {
                let r2 = d2 / (light.dir_range.w * light.dir_range.w);
                let window = clamp(1.0 - r2 * r2, 0.0, 1.0);
                radiance *= window * window;
            }
            if light.pos_kind.w == 2.0 {
                radiance *= smoothstep(light.color_outer.w, light.extra.x, dot(-l, light.dir_range.xyz));
            }
        }
        let ndl = dot(n, l);
        if ndl <= 0.0 || max(radiance.r, max(radiance.g, radiance.b)) <= 0.0 { continue; }
        if light.extra.y >= 0.0 {
            radiance *= shadow(i32(light.extra.y), world, n, ndl, light.extra.z, dist, clip.xy);
        }
        let h = normalize(l + v);
        let ndh = max(dot(n, h), 0.0);
        let f = f0 + (1.0 - f0) * grazing(dot(v, h));
        diffuse += (1.0 - f) * diffuse_color / PI * radiance * ndl * (1.0 - coat_f);
        specular += ggx(ndl, ndv, ndh, a2) * f * radiance * ndl * (1.0 - coat_f);
        if coat > 0.0 { specular += ggx(ndl, ndv, ndh, 0.00005) * coat_f * radiance * ndl; }
    }

    let ao = select(textureSampleLevel(ao_map, linear_sampler, clip.xy / g.viewport.xy, 0.0).r, 1.0, wet);
    // Analytic environment BRDF (Karis).
    let r = vec4f(-1.0, -0.0275, -0.572, 0.022) * rough + vec4f(1.0, 0.0425, 1.04, -0.04);
    let a004 = min(r.x * r.x, exp2(-9.28 * ndv)) * r.x + r.y;
    let ab = vec2f(-1.04, 1.04) * a004 + r.zw;
    var around = mix(g.ground.rgb, g.horizon.rgb, clamp(n.z + 1.0, 0.0, 1.0));
    around = mix(around, g.sky.rgb, max(n.z, 0.0));
    diffuse += diffuse_color * around * g.ground.w * 0.8 * ao * (1.0 - coat_f);
    let reflected = reflect(-v, n);
    let occlusion = mix(1.0, ao, 0.4 + 0.6 * rough);
    specular += (f0 * ab.x + ab.y) * environment(reflected, rough) * occlusion * (1.0 - coat_f);
    if coat > 0.0 { specular += environment(reflected, 0.05) * coat_f * occlusion; }

    return Lit(diffuse, specular, albedo, n, v, ndv, front);
}

fn surface(clip: vec4f, world: vec3f, normal: vec3f, local: vec3f, front_facing: bool, bent: bool, r0: vec3f, r1: vec3f) -> vec4f {
    let flags = u32(o.params.z);
    let s = shade(clip, world, normal, local, front_facing, bent, r0, r1, false);
    let diffuse = s.diffuse;
    let specular = s.specular;
    let ndv = s.ndv;
    let front = s.front;
    var color = diffuse + specular + o.emissive.rgb;
    var alpha = o.color.a;
    if !front && (flags & NO_BACK_TINT) == 0u { color = color * 0.25 + vec3f(0.16, 0.012, 0.012); }
    if alpha < 1.0 {
        // Glass reflects more at grazing angles and keeps its highlights.
        if (flags & WIRE) == 0u {
            let edge = alpha + (1.0 - alpha) * grazing(ndv);
            alpha = max(edge, min(dot(specular, vec3f(0.33)), 1.0));
            color = (diffuse + o.emissive.rgb) * alpha + specular;
        } else {
            color *= alpha;
        }
    }
    if g.misc.w > 0.0 {
        let fog = 1.0 - exp(-g.misc.w * distance(g.eye.xyz, world));
        color = mix(color, g.horizon.rgb * select(1.0, alpha, alpha < 1.0), fog);
    }
    // Opaque pixels carry 1 / view depth in alpha for the depth of field: unlike depth, it averages well
    // across the samples of an edge, and 0 is infinitely far.
    let near = 1.0 / max(dot(g.eye.xyz - world, g.back.xyz), 0.01);
    return vec4f(color, select(near, alpha, alpha < 1.0));
}

// View depth of what is behind: the nearest of the four texels around, so that nothing in front leaks in.
fn behind_depth(uv: vec2f) -> f32 {
    let size = vec2i(textureDimensions(behind_z));
    let at = vec2i(floor(uv * vec2f(size) - 0.5));
    var z = 1e5;
    for (var i = 0; i < 4; i++) {
        z = min(z, textureLoad(behind_z, clamp(at + vec2i(i & 1, i >> 1), vec2i(0), size - 1), 0).r);
    }
    return z;
}

@fragment fn fs_water(in: Surface, @builtin(front_facing) front_facing: bool) -> @location(0) vec4f {
    return water(in.clip, in.world, shade(in.clip, in.world, in.normal, in.local, front_facing, false, vec3f(0.0), vec3f(0.0), true));
}
@fragment fn fs_water_skin(in: Bent, @builtin(front_facing) front_facing: bool) -> @location(0) vec4f {
    return water(in.clip, in.world, shade(in.clip, in.world, in.normal, in.local, front_facing, true, in.r0, in.r1, true));
}

// A liquid: the picture behind, bent at the surface and absorbed on the way, under its reflections.
fn water(clip: vec4f, world: vec3f, s: Lit) -> vec4f {
    let size = max(o.emissive.w, 1e-3);
    let here = dot(g.eye.xyz - world, g.back.xyz);
    let slant = max(dot(s.v, g.back.xyz), 0.2);
    var uv = clip.xy / g.viewport.xy;
    var z = behind_depth(uv);
    // Where the bent ray (water's index of refraction) ends up on the screen. Nothing bends where there is no depth.
    let reach = clamp((z - here) / slant, 0.0, size * 0.6);
    let p = g.view_proj * vec4f(world + refract(-s.v, s.n, 0.75) * reach, 1.0);
    if p.w > 0.0 {
        let aim = clamp(p.xy / p.w * vec2f(0.5, -0.5) + 0.5, uv - 0.15, uv + 0.15);
        let to = clamp(aim, vec2f(0.001), vec2f(0.999));
        let there = behind_depth(to);
        if there >= here {
            uv = to;
            z = there;
        }
    }
    let deep = clamp((z - here) / slant, 0.0, size);
    // Beer-Lambert. The skin tints a little by itself, or a film of honey would vanish. Dividing by the root of the size keeps a cup nearly clear, a pool coloured and a drop of honey amber.
    let through = pow(max(s.albedo, vec3f(0.002)), vec3f(0.15 + 2.5 * deep / sqrt(size)));
    let back = textureSampleLevel(behind_map, linear_sampler, uv, 0.0).rgb;
    let fresnel = 0.02 + 0.98 * grazing(s.ndv);
    // What scatters back keeps deep water from turning black.
    let inside = (back * through + s.diffuse * s.albedo * (1.0 - through)) * (1.0 - fresnel);
    // Sun glints are capped: a whole pool of them would drown in bloom.
    var color = mix(s.diffuse, inside, o.scale.w) + min(s.specular, vec3f(5.0)) + o.emissive.rgb;
    if g.misc.w > 0.0 {
        color = mix(color, g.horizon.rgb, 1.0 - exp(-g.misc.w * distance(g.eye.xyz, world)));
    }
    return vec4f(color, 1.0 / max(here, 0.01));
}

// The same scene for weak GPUs: Lambert and Blinn-Phong, ambient from the hemisphere, and a cheaper curve.
@fragment fn fs_low(in: Surface, @builtin(front_facing) front_facing: bool) -> @location(0) vec4f {
    return low(in.clip, in.world, in.normal, in.local, front_facing, false, vec3f(0.0), vec3f(0.0));
}
@fragment fn fs_low_skin(in: Bent, @builtin(front_facing) front_facing: bool) -> @location(0) vec4f {
    damp = in.damp;
    return low(in.clip, in.world, in.normal, in.local, front_facing, true, in.r0, in.r1);
}

fn low(clip: vec4f, world: vec3f, normal: vec3f, local: vec3f, front_facing: bool, bent: bool, r0: vec3f, r1: vec3f) -> vec4f {
    let flags = u32(o.params.z);
    let front = front_facing != ((flags & MIRRORED) != 0u);
    var albedo = o.color.rgb;
    var rough = o.params.y;
    var local_n = normal;
    if o.tex.x >= 0.0 {
        let m = textured(local, local_n, dpdx(local), dpdy(local));
        albedo = m.albedo;
        rough += m.rough;
        local_n = m.normal;
    }
    albedo *= mix(vec3f(1.0), 0.3 + 0.35 * albedo, damp);
    rough = mix(rough, min(rough, 0.42), damp);
    var n = vec3f(0.0);
    if bent { n = turned(local_n, r0, r1); } else { n = unbent(local_n); }
    if !front { n = -n; }
    var v = g.back.xyz;
    if g.eye.w == 0.0 { v = normalize(g.eye.xyz - world); }
    let metallic = clamp(o.params.x, 0.0, 1.0);
    rough = clamp(rough, 0.07, 1.0);
    let shine = 2.0 / (rough * rough * rough * rough + 0.002);
    let f0 = mix(vec3f(0.04), albedo, metallic);
    var light_in = mix(g.ground.rgb, g.sky.rgb, n.z * 0.5 + 0.5) * g.ground.w * 0.8;
    var glint = vec3f(0.0);
    for (var i = 0u; i < u32(g.misc.x); i++) {
        var l = g.lights[i].dir_range.xyz;
        var radiance = g.lights[i].color_outer.rgb;
        let kind = g.lights[i].pos_kind.w;
        var dist = 1.0;
        if kind != 0.0 {
            let to = g.lights[i].pos_kind.xyz - world;
            let d2 = max(dot(to, to), 1e-4);
            dist = sqrt(d2);
            l = to / dist;
            radiance /= d2;
            let range = g.lights[i].dir_range.w;
            if range > 0.0 {
                let window = clamp(1.0 - d2 * d2 / (range * range * range * range), 0.0, 1.0);
                radiance *= window * window;
            }
            if kind == 2.0 {
                radiance *= smoothstep(g.lights[i].color_outer.w, g.lights[i].extra.x, dot(-l, g.lights[i].dir_range.xyz));
            }
        }
        let ndl = dot(n, l);
        if ndl <= 0.0 { continue; }
        if g.lights[i].extra.y >= 0.0 {
            radiance *= shadow(i32(g.lights[i].extra.y), world, n, ndl, g.lights[i].extra.z, dist, clip.xy);
        }
        light_in += radiance * (ndl / PI);
        let ndh = max(dot(n, normalize(l + v)), 0.0);
        glint += radiance * (pow(ndh, shine) * (shine + 2.0) * ndl / 25.0);
    }
    var diffuse = albedo * (1.0 - metallic) * light_in;
    let specular = f0 * (glint + environment(reflect(-v, n), rough) * (1.0 - 0.6 * rough));
    var color = diffuse + specular + o.emissive.rgb;
    // Liquids are glass here: there is no picture to bend.
    var alpha = min(o.color.a, 1.0 - 0.45 * o.scale.w);
    if !front && (flags & NO_BACK_TINT) == 0u && alpha >= 1.0 { color = color * 0.25 + vec3f(0.16, 0.012, 0.012); }
    if alpha < 1.0 {
        if (flags & WIRE) == 0u {
            alpha = max(alpha, min(dot(specular, vec3f(0.33)), 1.0));
            color = (diffuse + o.emissive.rgb) * alpha + specular;
        } else {
            color *= alpha;
        }
    }
    if g.misc.w > 0.0 {
        let fog = 1.0 - exp(-g.misc.w * distance(g.eye.xyz, world));
        color = mix(color, g.horizon.rgb * select(1.0, alpha, alpha < 1.0), fog);
    }
    let solid = select(1.0, alpha, alpha < 1.0);
    // Close to the curve of `tonemap` without its matrices.
    let x = color / max(solid, 1e-3) * g.misc.z * 0.9;
    let curve = clamp(x * (2.51 * x + 0.03) / (x * (2.43 * x + 0.59) + 0.14), vec3f(0.0), vec3f(1.0));
    return vec4f(finish(curve, clip.xy) * solid, solid);
}

struct Sky {
    @builtin(position) clip: vec4f,
    @location(0) ndc: vec2f,
}

@vertex fn vs_sky(@builtin(vertex_index) i: u32) -> Sky {
    let p = vec2f(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0);
    return Sky(vec4f(p, 1.0, 1.0), p);
}

@fragment fn fs_sky(in: Sky) -> @location(0) vec4f {
    // A flat background arrives already in the units of the target.
    if g.background.w != 0.0 {
        if g.viewport.z == 0.0 { return vec4f(g.background.rgb, 0.0); }
        return vec4f(encode(g.background.rgb), 1.0);
    }
    let dir = normalize(-g.back.xyz + g.right.xyz * in.ndc.x + g.up.xyz * in.ndc.y);
    var c = mix(g.horizon.rgb, g.sky.rgb, pow(smoothstep(0.0, 0.5, dir.z), 0.6));
    c = mix(c, g.ground.rgb, smoothstep(0.0, 0.12, -dir.z));
    if g.sun_dir.w != 0.0 {
        let d = max(dot(dir, g.sun_dir.xyz), 0.0);
        c += g.sun_color.rgb * (pow(d, 6.0) * 0.08 + pow(d, 80.0) * 0.25 + smoothstep(0.99985, 0.99993, d) * 12.0);
    }
    c = mix(c, g.horizon.rgb, clamp(g.misc.w * 25.0, 0.0, 1.0) * (1.0 - smoothstep(0.0, 0.3, abs(dir.z))));
    if g.viewport.z == 0.0 { return vec4f(c, 0.0001); }
    return vec4f(finish(tonemap(c * g.misc.z), in.clip.xy), 1.0);
}

@fragment fn fs_flat(in: Surface) -> @location(0) vec4f {
    return vec4f(encode(o.color.rgb), o.color.a);
}

@fragment fn fs_ghost(in: Surface) -> @location(0) vec4f {
    var v = g.back.xyz;
    if g.eye.w == 0.0 { v = normalize(g.eye.xyz - in.world); }
    let n = normalize((o.normal * vec4f(in.normal * o.scale.xyz, 0.0)).xyz);
    let rim = 1.0 - abs(dot(n, v));
    return vec4f(encode(o.color.rgb), o.color.a * (0.6 + rim));
}

// ---- effects: every particle is a quad ----

const PUFF = 0u;
const FLAME = 1u;
const STREAK = 2u;
const DOT = 3u;
const FLAKE = 4u;

struct Speck {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) world: vec3f,
    @location(2) @interpolate(flat, either) color: vec4f,
    @location(3) @interpolate(flat, either) more: vec4f,   // seed, age, light it gives, how much it hides
    @location(4) @interpolate(flat, either) lit: vec4f,    // light from the sky and lamps, w: radius
    @location(5) @interpolate(flat, either) shape: vec4f,  // kind, middle of the particle along the view, length over width of a streak, 1 for a tongue
}

@vertex fn vs_effect(@builtin(vertex_index) i: u32, @location(0) at: vec4f, @location(1) axis: vec4f, @location(2) color: vec4f, @location(3) more: vec4f) -> Speck {
    var corners = array<vec2f, 6>(
        vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(-1.0, 1.0), vec2f(-1.0, 1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0));
    let uv = corners[i];
    let kind = u32(axis.w);
    let right = normalize(g.right.xyz);
    let up = normalize(g.up.xyz);
    var out: Speck;
    // What is thinner than a pixel is drawn as wide as one and fainter.
    let row = vec3f(g.view_proj[0].y, g.view_proj[1].y, g.view_proj[2].y);
    let middle = g.view_proj * vec4f(at.xyz, 1.0);
    let pixel = 2.0 * max(middle.w, 1e-4) / (length(row) * g.viewport.y);
    let size = max(at.w, select(0.55, 0.75, kind == DOT || kind == FLAKE) * pixel);
    out.color = color;
    out.color.a *= min(at.w / size, 1.0) * select(1.0, at.w / size, kind == FLAKE);
    var u = right * size;
    var v = up * size;
    out.shape = vec4f(axis.w, 0.0, 1.0, 0.0);
    if kind == STREAK {
        var eye = g.back.xyz;
        if g.eye.w == 0.0 { eye = normalize(g.eye.xyz - at.xyz); }
        let long = axis.xyz * 0.5;
        var side = cross(long, eye);
        side = select(right, normalize(side), dot(side, side) > 1e-16);
        u = side * size;
        let half = length(long) + size;
        v = select(up, normalize(long), dot(long, long) > 1e-14) * half;
        out.shape.z = half / size;
    } else if kind == FLAME && dot(axis.xyz, axis.xyz) > 0.0 {
        // Turns with the tongue, but never lies flat when it is seen from above.
        let flat_axis = vec2f(dot(axis.xyz, right), dot(axis.xyz, up));
        let long = length(flat_axis);
        let dir = select(vec2f(0.0, 1.0), flat_axis / long, long > 1e-4);
        u = (right * dir.y - up * dir.x) * size;
        v = (right * dir.x + up * dir.y) * size * max(long, 1.0);
        out.shape.w = 1.0;
    } else if kind == FLAKE {
        let n = axis.xyz;
        u = normalize(cross(n, vec3f(sin(more.x * 40.0), cos(more.x * 40.0), 0.3))) * size;
        v = cross(n, u) * 0.6;
    }
    let world = at.xyz + u * uv.x + v * uv.y;
    out.world = world;
    out.uv = uv;
    out.more = more;
    out.clip = g.view_proj * vec4f(world, 1.0);
    out.shape.y = dot(g.eye.xyz - at.xyz, g.back.xyz);
    if g.eye.w == 0.0 && out.shape.y < size * 0.3 { out.clip = vec4f(0.0, 0.0, -1.0, 1.0); }
    // The sky from above, the ground from below, and lamps, all at the middle.
    var light = mix(g.ground.rgb, mix(g.sky.rgb, g.horizon.rgb, 0.4), 0.72) * g.ground.w * 0.9;
    for (var k = 0u; k < u32(g.misc.x); k++) {
        if g.lights[k].pos_kind.w == 0.0 { continue; }
        let to = g.lights[k].pos_kind.xyz - at.xyz;
        let d2 = dot(to, to);
        var part = g.lights[k].color_outer.rgb / max(d2, size * size * 6.0 + 0.1);
        if g.lights[k].pos_kind.w == 2.0 {
            part *= smoothstep(g.lights[k].color_outer.w, g.lights[k].extra.x, dot(-to / sqrt(max(d2, 1e-6)), g.lights[k].dir_range.xyz));
        }
        light += part * 0.2;
    }
    out.lit = vec4f(light, size);
    return out;
}

fn hash2(p: vec2f) -> f32 {
    let q = fract(vec3f(p.xyx) * 0.1031);
    let r = q + dot(q, q.yzx + 33.33);
    return fract((r.x + r.y) * r.z);
}

fn cloud(p: vec2f) -> f32 {
    let i = floor(p);
    let f = p - i;
    let k = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash2(i), hash2(i + vec2f(1.0, 0.0)), k.x), mix(hash2(i + vec2f(0.0, 1.0)), hash2(i + vec2f(1.0, 1.0)), k.x), k.y);
}

fn sunlight(in: Speck, n: vec3f, wrap: f32) -> vec3f {
    for (var k = 0u; k < u32(g.misc.x); k++) {
        if g.lights[k].pos_kind.w != 0.0 { continue; }
        let l = g.lights[k].dir_range.xyz;
        let slot = i32(g.lights[k].extra.y);
        var sun = g.lights[k].color_outer.rgb * clamp((dot(n, l) + wrap) / (1.0 + wrap), 0.0, 1.0) / PI;
        if slot >= 0 {
            let p = g.shadow[slot] * vec4f(in.world, 1.0);
            let q = p.xyz / p.w;
            let at = q.xy * vec2f(0.5, -0.5) + 0.5;
            if all(at > vec2f(0.0)) && all(at < vec2f(1.0)) && q.z < 1.0 {
                let rect = g.shadow_rect[slot];
                sun *= tap(rect, at, 1.0 / (rect.w * f32(textureDimensions(shadow_map).y)), q.z - 0.002);
            }
        }
        return sun;
    }
    return vec3f(0.0);
}

// Colour already multiplied by how much is there; alpha: how much it hides.
fn speck(in: Speck) -> vec4f {
    // Browsers allow derivatives only before anything branches.
    let face_on = cross(dpdx(in.world), dpdy(in.world));
    let kind = u32(in.shape.x);
    let uv = in.uv;
    let seed = in.more.x;
    let age = in.more.y;
    if kind == STREAK {
        // A capsule that thins out towards its end.
        let x = in.uv.x;
        let y = max(abs(uv.y) * in.shape.z - (in.shape.z - 1.0), 0.0);
        let there = clamp(1.4 * (1.0 - sqrt(x * x + y * y)), 0.0, 1.0) * in.color.a;
        let light = in.color.rgb * (in.lit.rgb * in.more.w + in.more.z);
        return vec4f(light * there, there * in.more.w);
    }
    if kind == FLAKE {
        let n = normalize(face_on + vec3f(1e-9));
        let light = in.lit.rgb + max(sunlight(in, n, 0.0), sunlight(in, -n, 0.0));
        return vec4f(in.color.rgb * light * in.color.a, in.color.a);
    }
    var r2 = dot(uv, uv);
    // Tongues are narrow at the top.
    if in.shape.w != 0.0 { r2 = pow(uv.x * (1.25 + 0.55 * uv.y), 2.0) + uv.y * uv.y; }
    if r2 >= 1.0 { return vec4f(0.0); }
    if kind == DOT {
        if in.more.z > 0.0 {
            let there = pow(1.0 - r2, 3.0) * in.color.a;
            return vec4f(in.color.rgb * there * in.more.z, 0.0);
        }
        let there = clamp((1.0 - r2) * 1.6, 0.0, 1.0) * in.color.a;
        return vec4f(in.color.rgb * (in.lit.rgb + sunlight(in, normalize(g.back.xyz + vec3f(0.0, 0.0, 0.6)), 0.7)) * there, there);
    }
    let spin = seed * 6.283;
    let turned = vec2f(uv.x * cos(spin) - uv.y * sin(spin), uv.x * sin(spin) + uv.y * cos(spin));
    if kind == FLAME {
        // Tongues: noise that runs upwards and eats the flame from the edge as it ages.
        // A ball of fire is made of rolling clouds instead.
        let p = select(turned * 1.9, vec2f(uv.x * 1.9, uv.y * 1.15 - age * 3.4), in.shape.w != 0.0) + seed * 57.0;
        let n = cloud(p * 1.3) * 0.62 + cloud(p * 2.9 + 7.0) * 0.38;
        if in.shape.w == 0.0 {
            let there = smoothstep(0.02, 0.5, (1.0 - r2) * (0.3 + 1.3 * n) - 0.1) * in.color.a;
            let heat = clamp((n - 0.42) * 2.6 + (1.0 - r2) * 0.35 - age * 0.9 + 0.35, 0.0, 1.0);
            let glow = mix(in.color.rgb * vec3f(0.35, 0.22, 0.2), vec3f(in.color.r, in.color.g * 1.7, in.color.b * 3.0), heat) * (0.25 + 2.2 * heat * heat);
            return vec4f(glow * there * in.more.z, there * in.more.w);
        }
        let body = 1.0 - r2;
        let there = smoothstep(0.0, 0.42, body * (0.55 + 0.75 * n) - 0.2 - 0.38 * age + 0.12) * in.color.a;
        let heat = clamp(body * 1.05 + n * 0.45 - age * 0.95 - 0.12, 0.0, 1.0);
        // From the colour of the flame at its cool edge to nearly white inside.
        let hot = mix(in.color.rgb, vec3f(1.0), 0.12) * vec3f(1.0, 1.35, 0.9);
        let glow = mix(in.color.rgb * 0.7, hot, heat) * (0.3 + 1.5 * heat * heat) * in.more.z;
        return vec4f(glow * there, there * in.more.w * (1.0 - 0.35 * heat));
    }
    let p = turned * 1.7 + seed * 91.0 + vec2f(age * 1.2, 0.0);
    let n = cloud(p) * 0.55 + cloud(p * 2.3 + 3.0) * 0.3 + cloud(p * 5.1 + 9.0) * 0.15;
    let there = smoothstep(0.05, 0.75, (1.0 - r2) * (0.35 + 1.25 * n) - 0.12) * in.color.a;
    let bump = vec2f(uv.x, uv.y) + (n - 0.5) * 1.1;
    let face = normalize(normalize(g.right.xyz) * bump.x + normalize(g.up.xyz) * bump.y + g.back.xyz * sqrt(max(1.0 - r2, 0.05)));
    let light = in.lit.rgb * (0.82 + 0.3 * face.z) + sunlight(in, face, 0.6);
    let ember = vec3f(1.0, 0.24, 0.03) * in.more.z * smoothstep(0.35, 0.7, n) * 3.0;
    return vec4f((in.color.rgb * light + ember) * there, there);
}

fn hazy(c: vec4f, world: vec3f) -> vec4f {
    if g.misc.w <= 0.0 { return c; }
    return vec4f(mix(c.rgb, g.horizon.rgb * c.a, 1.0 - exp(-g.misc.w * distance(g.eye.xyz, world))), c.a);
}

@fragment fn fs_effect(in: Speck) -> @location(0) vec4f {
    var c = hazy(speck(in), in.world);
    let kind = u32(in.shape.x);
    if kind == PUFF || kind == FLAME {
        // Clouds do not end where a wall cuts through them, nor in front of the eye.
        let room = behind_depth(in.clip.xy / g.viewport.xy) - in.shape.y;
        c *= clamp(room / in.lit.w * 0.9 + 0.55, 0.0, 1.0) * clamp(in.shape.y / in.lit.w - 0.3, 0.0, 1.0);
    }
    return c;
}

@fragment fn fs_effect_low(in: Speck) -> @location(0) vec4f {
    let c = hazy(speck(in), in.world);
    // Light that only adds has to hide a little here, or it could not be brighter than white.
    let there = clamp(max(c.a, max(c.r, max(c.g, c.b)) * g.misc.z), 0.0, 1.0);
    if there <= 0.0 { return vec4f(0.0); }
    let x = c.rgb / there * g.misc.z * 0.9;
    let curve = clamp(x * (2.51 * x + 0.03) / (x * (2.43 * x + 0.59) + 0.14), vec3f(0.0), vec3f(1.0));
    return vec4f(encode(curve) * there, there);
}

struct Line {
    @builtin(position) clip: vec4f,
    @location(0) @interpolate(flat, either) a: vec2f,
    @location(1) @interpolate(flat, either) b: vec2f,
}

// Screen-space capsule around a segment; a zero-length segment is a round dot.
@vertex fn vs_line(@builtin(vertex_index) i: u32, @location(0) pa: vec3f, @location(1) pb: vec3f) -> Line {
    var a = g.view_proj * vec4f(pulled((o.model * vec4f(pa, 1.0)).xyz, o.params.w), 1.0);
    var b = g.view_proj * vec4f(pulled((o.model * vec4f(pb, 1.0)).xyz, o.params.w), 1.0);
    var out: Line;
    if a.z < 0.0 && b.z < 0.0 {
        out.clip = vec4f(0.0, 0.0, -1.0, 1.0);
        return out;
    }
    if a.z < 0.0 { a = mix(a, b, a.z / (a.z - b.z)); }
    if b.z < 0.0 { b = mix(b, a, b.z / (b.z - a.z)); }
    let half = g.viewport.xy * 0.5;
    let sa = a.xy / a.w * half;
    let sb = b.xy / b.w * half;
    var dir = vec2f(1.0, 0.0);
    if distance(sa, sb) > 1e-4 { dir = normalize(sb - sa); }
    // Two triangles: 0 1 2, 2 1 3.
    var corners = array<u32, 6>(0u, 1u, 2u, 2u, 1u, 3u);
    let c = corners[i];
    let at_b = (c & 1u) != 0u;
    let side = select(-1.0, 1.0, (c & 2u) != 0u);
    let along = select(-1.0, 1.0, at_b);
    let end = select(a, b, at_b);
    let p = select(sa, sb, at_b) + (dir * along + vec2f(-dir.y, dir.x) * side) * (o.params.x * 0.5 + 1.0);
    out.clip = vec4f(p / half * end.w, end.z, end.w);
    out.a = vec2f(sa.x + half.x, half.y - sa.y);
    out.b = vec2f(sb.x + half.x, half.y - sb.y);
    return out;
}

@fragment fn fs_line(in: Line) -> @location(0) vec4f {
    let ab = in.b - in.a;
    let ap = in.clip.xy - in.a;
    let t = clamp(dot(ap, ab) / max(dot(ab, ab), 1e-6), 0.0, 1.0);
    let alpha = clamp(o.params.x * 0.5 + 0.5 - length(ap - ab * t), 0.0, 1.0);
    return vec4f(encode(o.color.rgb), o.color.a * alpha);
}

struct Ground {
    @builtin(position) clip: vec4f,
    @location(0) p: vec2f,
}

@vertex fn vs_grid(@builtin(vertex_index) i: u32) -> Ground {
    var corners = array<vec2f, 6>(
        vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(-1.0, 1.0), vec2f(-1.0, 1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0));
    var out: Ground;
    out.p = g.grid.xy + corners[i] * g.viewport.w;
    // Pushed away a little so geometry lying on z = 0 wins.
    out.clip = g.view_proj * vec4f(pulled(vec3f(out.p, 0.0), -0.0008), 1.0);
    return out;
}

fn grid_lines(p: vec2f, fw: vec2f, spacing: f32) -> f32 {
    let q = p / spacing;
    let w = max(fw / spacing, vec2f(1e-6));
    let d = abs(fract(q - 0.5) - 0.5) / w;
    let line = clamp(1.0 - d, vec2f(0.0), vec2f(1.0));
    // Fade out before lines get denser than the pixels.
    let fade = 1.0 - smoothstep(vec2f(0.03), vec2f(0.2), w);
    return max(line.x * fade.x, line.y * fade.y);
}

@fragment fn fs_grid(in: Ground) -> @location(0) vec4f {
    let fw = fwidth(in.p);
    let minor = grid_lines(in.p, fw, 1.0);
    let major = grid_lines(in.p, fw, 10.0);
    var color = vec3f(0.22);
    var alpha = max(minor * 0.2, major * 0.5);
    let axis = clamp(1.6 - abs(in.p) / max(fw, vec2f(1e-6)), vec2f(0.0), vec2f(1.0));
    if axis.y > 0.0 {
        color = mix(color, vec3f(0.62, 0.07, 0.09), axis.y);
        alpha = max(alpha, axis.y);
    }
    if axis.x > 0.0 {
        color = mix(color, vec3f(0.14, 0.42, 0.05), axis.x);
        alpha = max(alpha, axis.x);
    }
    alpha *= 1.0 - smoothstep(0.15, 0.85, distance(in.p, g.grid.xy) / g.viewport.w);
    return vec4f(encode(color), alpha);
}
