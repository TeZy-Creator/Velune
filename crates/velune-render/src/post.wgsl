struct Params {
    view: vec4f,  // tan half fov x y, ortho, occlusion radius
    fx: vec4f,    // bloom, exposure, focus, blur pixels per unit of defocus
    more: vec4f,  // encode sRGB, occlusion samples, depth of field, occlusion strength
}
@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var t0: texture_2d<f32>;
@group(0) @binding(2) var t1: texture_2d<f32>;
@group(0) @binding(3) var t2: texture_2d<f32>;
@group(0) @binding(4) var depth: texture_2d<f32>;
@group(0) @binding(5) var samp: sampler;

@vertex fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}

fn z_at(q: vec2i) -> f32 {
    return textureLoad(depth, clamp(q, vec2i(0), vec2i(textureDimensions(depth)) - 1), 0).r;
}

// View-space position of a half resolution texel.
fn position(q: vec2i) -> vec3f {
    let z = z_at(q);
    var xy = ((vec2f(q) + 0.5) / vec2f(textureDimensions(depth)) * 2.0 - 1.0) * p.view.xy;
    if p.view.z == 0.0 { xy *= z; }
    return vec3f(xy, z);
}

@fragment fn fs_ao(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let q = vec2i(at.xy);
    let c = position(q);
    if c.z > 9000.0 { return vec4f(1.0); }
    // The nearer neighbour on each axis, so that normals stay clean at silhouettes.
    var dx = position(q + vec2i(1, 0)) - c;
    let dx2 = c - position(q - vec2i(1, 0));
    if abs(dx2.z) < abs(dx.z) { dx = dx2; }
    var dy = position(q + vec2i(0, 1)) - c;
    let dy2 = c - position(q - vec2i(0, 1));
    if abs(dy2.z) < abs(dy.z) { dy = dy2; }
    var n = normalize(cross(dy, dx));
    let toward = select(vec3f(0.0, 0.0, 1.0), c, p.view.z == 0.0);
    if dot(n, toward) > 0.0 { n = -n; }

    let height = f32(textureDimensions(depth).y);
    let radius = p.view.w;
    let pixels = min(radius * height * 0.5 / (p.view.y * select(1.0, c.z, p.view.z == 0.0)), height * 0.15);
    // A repeating 4x4 pattern, which the blur averages out completely.
    let turn = f32((q.x & 3) * 4 + (q.y & 3)) / 16.0;
    let count = i32(p.more.y);
    var sum = 0.0;
    for (var i = 0; i < count; i++) {
        let r = (f32(i) + 0.3 + turn * 0.7) / f32(count);
        let a = (f32(i) * 2.399963 + turn * 6.2831853);
        let v = position(q + vec2i(round(vec2f(cos(a), sin(a)) * max(r * pixels, 1.0)))) - c;
        let d2 = dot(v, v);
        let near = max(1.0 - d2 / (radius * radius), 0.0);
        sum += max(dot(v, n) / sqrt(d2 + 1e-8) - 0.12, 0.0) * near;
    }
    return vec4f(clamp(1.0 - sum / f32(count) * 2.6, 0.0, 1.0));
}

@fragment fn fs_blur(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let q = vec2i(at.xy);
    let z = z_at(q);
    var sum = 0.0;
    var total = 0.0;
    for (var y = -2; y < 2; y++) {
        for (var x = -2; x < 2; x++) {
            let s = q + vec2i(x, y);
            let w = max(1.0 - abs(z_at(s) - z) / (0.04 * z + 0.01), 0.0) + 1e-4;
            sum += textureLoad(t0, clamp(s, vec2i(0), vec2i(textureDimensions(t0)) - 1), 0).r * w;
            total += w;
        }
    }
    return vec4f(mix(1.0, sum / total, p.more.w));
}

// Four bilinear taps, `spread` source texels from the centre of a half-size target.
fn four(t: texture_2d<f32>, uv: vec2f, spread: f32) -> vec3f {
    let d = spread / vec2f(textureDimensions(t));
    return (textureSampleLevel(t, samp, uv + vec2f(-d.x, -d.y), 0.0).rgb
        + textureSampleLevel(t, samp, uv + vec2f(d.x, -d.y), 0.0).rgb
        + textureSampleLevel(t, samp, uv + vec2f(-d.x, d.y), 0.0).rgb
        + textureSampleLevel(t, samp, uv + vec2f(d.x, d.y), 0.0).rgb) * 0.25;
}

fn half_uv(at: vec2f, source: vec2u) -> vec2f {
    return at / vec2f(max(source / 2u, vec2u(1u)));
}

@fragment fn fs_bright(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let uv = half_uv(at.xy, textureDimensions(t0));
    // A plain background (alpha 0) never glows.
    if textureSampleLevel(t0, samp, uv, 0.0).a == 0.0 { return vec4f(0.0); }
    let c = min(four(t0, uv, 1.0) * p.fx.y, vec3f(40.0));
    let l = max(c.r, max(c.g, c.b));
    return vec4f(c * max(l - 1.2, 0.0) / max(l, 1e-4), 1.0);
}

@fragment fn fs_down(@builtin(position) at: vec4f) -> @location(0) vec4f {
    return vec4f(four(t0, half_uv(at.xy, textureDimensions(t0)), 1.0), 1.0);
}

@fragment fn fs_up(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let target_size = vec2f(textureDimensions(t0) * 2u);
    return vec4f(four(t0, at.xy / target_size, 0.75), 1.0);
}

// Blur radius in full resolution pixels, from 1 / depth.
fn coc(near: f32) -> f32 {
    return min(abs(1.0 - p.fx.z * near), 1.0) * p.fx.w;
}

@fragment fn fs_dof(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let size = vec2f(textureDimensions(t0));
    let uv = half_uv(at.xy, textureDimensions(t0));
    // The nearest of the four pixels, whole: averaging across an edge would make up depths and colours.
    let q = vec2i(at.xy) * 2;
    var centre = textureLoad(t0, min(q, vec2i(size) - 1), 0);
    for (var i = 1; i < 4; i++) {
        let s = textureLoad(t0, min(q + vec2i(i & 1, i >> 1), vec2i(size) - 1), 0);
        if s.a > centre.a { centre = s; }
    }
    let own = coc(centre.a);
    var sum = centre.rgb;
    var total = 1.0;
    var spread = own;
    for (var i = 1; i < 40; i++) {
        let r = sqrt(f32(i) / 40.0) * p.fx.w;
        let a = f32(i) * 2.399963;
        let to = uv + vec2f(cos(a), sin(a)) * r / size;
        let s = textureLoad(t0, clamp(vec2i(to * size), vec2i(0), vec2i(size) - 1), 0);
        var c = coc(s.a);
        // What lies behind may not bleed over something sharp.
        if s.a < centre.a { c = min(c, own * 2.0); }
        let w = smoothstep(r - 1.5, r + 1.5, c);
        sum += mix(sum / total, s.rgb, w);
        total += 1.0;
        spread = max(spread, c * w);
    }
    return vec4f(sum / total, spread);
}

// ACES fitted (Stephen Hill): keeps hues better than the per-channel curve. Same as in shader.wgsl.
fn tonemap(c: vec3f) -> vec3f {
    let into = mat3x3f(0.59719, 0.07600, 0.02840, 0.35458, 0.90834, 0.13383, 0.04823, 0.01566, 0.83777);
    let out = mat3x3f(1.60475, -0.10208, -0.00327, -0.53108, 1.10813, -0.07276, -0.07367, -0.00605, 1.07602);
    let x = into * (c * 1.5);
    let y = (x * (x + 0.0245786) - 0.000090537) / (x * (0.983729 * x + 0.4329510) + 0.238081);
    return clamp(out * y, vec3f(0.0), vec3f(1.0));
}

// One sRGB step of noise against banding, in the units of the target. Same as in shader.wgsl.
fn finish(c: vec3f, at: vec2f) -> vec3f {
    let n = (fract(52.9829189 * fract(dot(at, vec2f(0.06711056, 0.00583715)))) - 0.5) / 255.0;
    if p.more.x == 0.0 { return max(c + n * (2.1 * sqrt(c) + 0.08), vec3f(0.0)); }
    return select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308)) + n;
}

@fragment fn fs_composite(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let hdr = textureLoad(t0, vec2i(at.xy), 0);
    let uv = at.xy / vec2f(textureDimensions(t0));
    var color = hdr.rgb;
    if p.more.z != 0.0 {
        let blurred = textureSampleLevel(t2, samp, uv, 0.0);
        color = mix(color, blurred.rgb, smoothstep(0.5, 2.5, max(coc(hdr.a), blurred.a)));
    }
    color *= p.fx.y;
    if p.fx.x > 0.0 { color += textureSampleLevel(t1, samp, uv, 0.0).rgb * p.fx.x; }
    return vec4f(finish(tonemap(color), at.xy), 1.0);
}
