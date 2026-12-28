// Scales the developed frame to the window and applies the look.

struct View {
    uv_origin: vec2f,   // visible part of the frame
    uv_size: vec2f,
    size: vec2f,        // frame size in pixels
    ratio: vec2f,       // frame pixels per screen pixel
    gains: vec4f,
    m0: vec4f,
    m1: vec4f,
    m2: vec4f,
    exposure: f32,
    contrast: f32,
    saturation: f32,
    sharpen: f32,
    curve: u32,         // 0 standard, 1 Rec.709, 2 log, 3 linear
    rebuild: u32,
    lut_size: f32,      // 0 = no LUT
    to_linear: u32,     // the target converts to sRGB itself
    quick: u32,         // simplest scaling, for slow graphics cards
}

@group(0) @binding(0) var<uniform> v: View;
@group(0) @binding(1) var frame: texture_2d<f32>;
@group(0) @binding(2) var smp: sampler;
@group(0) @binding(3) var lut: texture_3d<f32>;

struct Vary { @builtin(position) pos: vec4f, @location(0) uv: vec2f }

@vertex
fn vs(@builtin(vertex_index) i: u32) -> Vary {
    let c = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return Vary(vec4f(c.x * 2.0 - 1.0, 1.0 - c.y * 2.0, 0.0, 1.0), v.uv_origin + c * v.uv_size);
}

fn balance(raw: vec3f) -> vec3f {
    let g = v.gains.rgb;
    let c = raw * g;
    // The smallest gain is 1, so clipping there keeps blown areas white.
    if v.rebuild == 0u { return min(c, vec3f(1.0)); }
    // Otherwise guess clipped channels from the ones that still have detail,
    // and fade to white where nothing is left.
    let clip = smoothstep(vec3f(0.90), vec3f(0.99), raw);
    let others = 0.5 * (c.gbr + c.brg);
    let guess = mix(c, max(c, others), clip);
    let gone = min(clip.r, min(clip.g, clip.b));
    return mix(guess, vec3f(max(g.r, max(g.g, g.b))), gone);
}

// White balance comes before scaling: blown highlights can only be told apart
// while they aren't mixed with their surroundings yet.
fn tap(uv: vec2f) -> vec3f { return balance(textureSampleLevel(frame, smp, uv, 0.0).rgb); }

// Catmull-Rom from nine bilinear reads.
fn bicubic(uv: vec2f) -> vec3f {
    let pos = uv * v.size;
    let c = floor(pos - 0.5) + 0.5;
    let f = pos - c;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let a = (c - 1.0) / v.size;
    let b = (c + w2 / w12) / v.size;
    let d = (c + 2.0) / v.size;
    return (tap(vec2f(a.x, a.y)) * w0.x + tap(vec2f(b.x, a.y)) * w12.x + tap(vec2f(d.x, a.y)) * w3.x) * w0.y
        + (tap(vec2f(a.x, b.y)) * w0.x + tap(vec2f(b.x, b.y)) * w12.x + tap(vec2f(d.x, b.y)) * w3.x) * w12.y
        + (tap(vec2f(a.x, d.y)) * w0.x + tap(vec2f(b.x, d.y)) * w12.x + tap(vec2f(d.x, d.y)) * w3.x) * w3.y;
}

fn resample(uv: vec2f) -> vec3f {
    if v.quick != 0u && all(v.ratio < vec2f(1.6)) { return tap(uv); }
    if all(v.ratio < vec2f(1.01)) { return bicubic(uv); }
    // Box filter over the screen pixel, so fine detail doesn't shimmer.
    let n = vec2i(clamp(ceil(v.ratio / 1.5), vec2f(1.0), vec2f(8.0)));
    let step = v.ratio / v.size / vec2f(n);
    var sum = vec3f(0.0);
    for (var y = 0; y < n.y; y++) {
        for (var x = 0; x < n.x; x++) {
            sum += tap(uv + (vec2f(f32(x), f32(y)) - 0.5 * vec2f(n - 1)) * step);
        }
    }
    return sum / f32(n.x * n.y);
}

fn luma(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }

// Straight up to one half, then rolls off smoothly.
fn shoulder(x: f32) -> f32 {
    return select(x, 1.0 - 0.5 * exp(1.0 - 2.0 * x), x > 0.5);
}

fn srgb(x: vec3f) -> vec3f {
    let c = clamp(x, vec3f(0.0), vec3f(1.0));
    return select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308));
}

fn encode(lin: vec3f) -> vec3f {
    switch v.curve {
        case 0u: {
            // Scaled so that the brightest recordable value ends up white.
            let top = select(1.0, max(v.gains.r, max(v.gains.g, v.gains.b)), v.rebuild != 0u);
            let k = 1.0 / shoulder(top * max(v.exposure, 1.0));
            return srgb(vec3f(shoulder(lin.r), shoulder(lin.g), shoulder(lin.b)) * k);
        }
        case 1u: {
            let c = clamp(lin, vec3f(0.0), vec3f(1.0));
            return select(1.099 * pow(c, vec3f(0.45)) - 0.099, c * 4.5, c < vec3f(0.018));
        }
        case 2u: {
            // ARRI LogC3, EI 800
            let c = max(lin, vec3f(-0.01));
            let hi = 0.247190 * log(max(5.555556 * c + 0.052272, vec3f(1e-6))) / 2.302585 + 0.385537;
            return clamp(select(hi, 5.367655 * c + 0.092809, c < vec3f(0.010591)), vec3f(0.0), vec3f(1.0));
        }
        default: { return clamp(lin, vec3f(0.0), vec3f(1.0)); }
    }
}

@fragment
fn fs(in: Vary) -> @location(0) vec4f {
    var c = resample(in.uv);
    if v.sharpen > 0.0 {
        // Unsharp mask at the scale of whichever pixels are larger.
        let d = max(v.ratio, vec2f(1.0)) / v.size;
        let blur = 0.25 * (tap(in.uv + vec2f(d.x, 0.0)) + tap(in.uv - vec2f(d.x, 0.0))
            + tap(in.uv + vec2f(0.0, d.y)) + tap(in.uv - vec2f(0.0, d.y)));
        let amount = v.sharpen * (c.g - blur.g);
        c = max(c + amount * c / max(c.g, 0.02), vec3f(0.0));
    }
    var lin = vec3f(dot(v.m0.rgb, c), dot(v.m1.rgb, c), dot(v.m2.rgb, c)) * v.exposure;
    lin = max(mix(vec3f(luma(lin)), lin, v.saturation), vec3f(0.0));
    var o = encode(lin);
    // S-curve that leaves black, middle grey and white in place.
    let contrast = v.contrast + select(0.0, 0.25, v.curve == 0u);
    o += contrast * 4.0 * o * (1.0 - o) * (o - 0.45);
    if v.lut_size > 0.0 {
        o = textureSampleLevel(lut, smp, clamp(o, vec3f(0.0), vec3f(1.0)) * (1.0 - 1.0 / v.lut_size) + 0.5 / v.lut_size, 0.0).rgb;
    }
    // Half a step of noise hides banding on 8-bit screens.
    let n = fract(52.9829189 * fract(dot(in.pos.xy, vec2f(0.06711056, 0.00583715)))) - 0.5;
    o = clamp(o + n / 255.0, vec3f(0.0), vec3f(1.0));
    if v.to_linear != 0u {
        o = select(pow((o + 0.055) / 1.055, vec3f(2.4)), o / 12.92, o <= vec3f(0.04045));
    }
    return vec4f(o, 1.0);
}
