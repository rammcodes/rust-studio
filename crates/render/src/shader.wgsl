// Draws one finished frame in a single full-screen pass:
// background -> shadow -> recording -> click ring -> cursor.
//
// "Canvas pixels" are output pixels before the camera zoom is applied.

const MAX_SAMPLES: u32 = 32u;

struct Sample {
    camera: vec4f, // centre xy (0..1), width, unused
    cursor: vec4f, // position (canvas px), canvas px per artwork unit, unused
}

struct Frame {
    out_size: vec2f,
    card_pos: vec2f,
    card_size: vec2f,
    radius: f32,
    shadow: f32,
    colours: array<vec4f, 4>, // sRGB: top left, top right, bottom left, bottom right
    ring: vec4f,              // centre (canvas px), radius, alpha
    capture_scale: f32,       // canvas px per video px
    ring_width: f32,
    cursor_shape: u32,
    camera_samples: u32,
    cursor_samples: u32,
    art_scale: f32,           // atlas texels per artwork unit
    art_size: f32,            // atlas cell size in artwork units
    art_origin: f32,          // hotspot offset inside the cell, artwork units
    samples: array<Sample, 32>,
}

@group(0) @binding(0) var<uniform> f: Frame;
@group(0) @binding(1) var screen: texture_2d<f32>;
@group(0) @binding(2) var cursors: texture_2d_array<f32>;
@group(0) @binding(3) var samp: sampler;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32((i << 1u) & 2u) * 2.0 - 1.0, 1.0 - f32(i & 2u) * 2.0, 0.0, 1.0);
}

fn to_linear(c: vec3f) -> vec3f {
    return select(pow((c + 0.055) / 1.055, vec3f(2.4)), c / 12.92, c <= vec3f(0.04045));
}
fn to_srgb(c: vec3f) -> vec3f {
    return select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308));
}

fn background(uv: vec2f) -> vec3f {
    // Bend the coordinates a little so it reads as light, not a colour ramp.
    let bent = uv + 0.09 * vec2f(sin(uv.y * 4.2 + 0.6), sin(uv.x * 3.6 + 2.1));
    let k = smoothstep(vec2f(0.0), vec2f(1.0), bent);
    let top = mix(f.colours[0].rgb, f.colours[1].rgb, k.x);
    let bottom = mix(f.colours[2].rgb, f.colours[3].rgb, k.x);
    return to_linear(mix(top, bottom, k.y));
}

fn card_distance(q: vec2f) -> f32 {
    let half = f.card_size * 0.5;
    let d = abs(q - f.card_pos - half) - half + f.radius;
    return length(max(d, vec2f(0.0))) + min(max(d.x, d.y), 0.0) - f.radius;
}

fn erf2(x: vec2f) -> vec2f {
    let a = abs(x);
    let r = 1.0 + (0.278393 + (0.230389 + 0.078108 * a * a) * a) * a;
    let r4 = r * r * r * r;
    return sign(x) * (1.0 - 1.0 / r4);
}

// A box blurred by a Gaussian, solved directly.
fn box_shadow(q: vec2f, sigma: f32, drop: f32) -> f32 {
    let p = q - vec2f(0.0, drop);
    let k = 0.70710678 / sigma;
    let v = 0.5 * (erf2((p - f.card_pos) * k) - erf2((p - f.card_pos - f.card_size) * k));
    return v.x * v.y;
}

// Sharp 9-tap Catmull-Rom, for when the recording is magnified.
fn sample_sharp(uv: vec2f) -> vec3f {
    let size = vec2f(textureDimensions(screen));
    let p = uv * size;
    let c = floor(p - 0.5) + 0.5;
    let t = p - c;
    let w0 = t * (-0.5 + t * (1.0 - 0.5 * t));
    let w1 = 1.0 + t * t * (-2.5 + 1.5 * t);
    let w2 = t * (0.5 + t * (2.0 - 1.5 * t));
    let w3 = t * t * (-0.5 + 0.5 * t);
    let w12 = w1 + w2;
    let xs = array<vec2f, 3>((c - 1.0) / size, (c + w2 / w12) / size, (c + 2.0) / size);
    let ws = array<vec2f, 3>(w0, w12, w3);
    var sum = vec3f(0.0);
    for (var y = 0; y < 3; y++) {
        for (var x = 0; x < 3; x++) {
            let tap = textureSampleLevel(screen, samp, vec2f(xs[x].x, xs[y].y), 0.0).rgb;
            sum += tap * ws[x].x * ws[y].y;
        }
    }
    return clamp(sum, vec3f(0.0), vec3f(1.0));
}

// Four taps spread over the output pixel, for when it is shrunk.
fn sample_shrunk(uv: vec2f, ratio: f32) -> vec3f {
    let o = 0.25 * ratio / vec2f(textureDimensions(screen));
    let lod = max(log2(ratio) - 1.0, 0.0);
    return 0.25 * (textureSampleLevel(screen, samp, uv + vec2f(-o.x, -o.y), lod).rgb
        + textureSampleLevel(screen, samp, uv + vec2f(o.x, -o.y), lod).rgb
        + textureSampleLevel(screen, samp, uv + vec2f(-o.x, o.y), lod).rgb
        + textureSampleLevel(screen, samp, uv + vec2f(o.x, o.y), lod).rgb);
}

fn recording(uv: vec2f, ratio: f32, fast: bool) -> vec3f {
    if (fast) {
        return textureSampleLevel(screen, samp, uv, max(log2(ratio), 0.0)).rgb;
    }
    // Fade between the two so sharpness never visibly switches mid-zoom.
    let k = smoothstep(0.95, 1.35, ratio);
    if (k <= 0.0) { return sample_sharp(uv); }
    if (k >= 1.0) { return sample_shrunk(uv, ratio); }
    return mix(sample_sharp(uv), sample_shrunk(uv, ratio), k);
}

fn to_canvas(p: vec2f, cam: vec4f) -> vec2f {
    return ((p / f.out_size - 0.5) * cam.z + cam.xy) * f.out_size;
}

fn scene(p: vec2f, cam: vec4f, bg: vec3f, fast: bool) -> vec3f {
    let q = to_canvas(p, cam);
    let d = card_distance(q);
    let cover = clamp(0.5 - d / cam.z, 0.0, 1.0);
    var c = bg;
    if (cover < 1.0) {
        let unit = min(f.out_size.x, f.out_size.y);
        let soft = 0.55 * box_shadow(q, unit * 0.035, unit * 0.022);
        let tight = 0.35 * box_shadow(q, unit * 0.007, unit * 0.004);
        c *= 1.0 - f.shadow * (soft + tight);
    }
    if (cover > 0.0) {
        let uv = (q - f.card_pos) / f.card_size;
        var r = recording(uv, cam.z / f.capture_scale, fast);
        if (f.ring.w > 0.0) {
            let e = abs(distance(q, f.ring.xy) - f.ring.z);
            let a = f.ring.w * smoothstep(f.ring_width, 0.0, e);
            r = mix(r, vec3f(0.10, 0.32, 1.0), a);
        }
        c = mix(c, r, cover);
    }
    return c;
}

// Premultiplied colour of the cursor at an output pixel.
fn cursor(p: vec2f, s: Sample) -> vec4f {
    let art = (to_canvas(p, s.camera) - s.cursor.xy) / s.cursor.z + f.art_origin;
    if (any(art <= vec2f(0.0)) || any(art >= vec2f(f.art_size))) {
        return vec4f(0.0);
    }
    let texels_per_px = f.art_scale * s.camera.z / s.cursor.z;
    let lod = max(log2(texels_per_px) - 0.35, 0.0);
    return textureSampleLevel(cursors, samp, art / f.art_size, f.cursor_shape, lod);
}

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = pos.xy;
    // The background drifts slightly with the camera, which gives some depth.
    let mid = f.samples[MAX_SAMPLES / 2u].camera;
    let bg = background(mix(p, to_canvas(p, mid), 0.22) / f.out_size);

    var c = vec3f(0.0);
    let n = f.camera_samples;
    for (var i = 0u; i < n; i++) {
        c += scene(p, f.samples[pick(i, n)].camera, bg, n > 8u);
    }
    c /= f32(n);

    var over = vec4f(0.0);
    let m = f.cursor_samples;
    for (var i = 0u; i < m; i++) {
        over += cursor(p, f.samples[pick(i, m)]);
    }
    over /= f32(max(m, 1u)); // zero samples hides the cursor
    c = c * (1.0 - over.a) + over.rgb;

    // Fixed-pattern dither keeps the gradient from banding.
    let noise = fract(52.9829189 * fract(dot(floor(p), vec2f(0.06711056, 0.00583715)))) - 0.5;
    return vec4f(to_srgb(c) + noise / 255.0, 1.0);
}

// Spreads n picks evenly over the shutter; a single pick takes the middle.
fn pick(i: u32, n: u32) -> u32 {
    return (i * MAX_SAMPLES + MAX_SAMPLES / 2u) / n;
}
