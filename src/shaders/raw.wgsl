// Raw development: from recorded bits to linear camera RGB.
//
// Intermediate raw images are r32float, 14-bit scale, relative to black.
// The Bayer order is always RGGB, as on every Canon sensor Magic Lantern runs on.

struct Params {
    size: vec2i,
    bits: u32,
    flags: u32,
    scale: f32,       // recorded units to 14-bit scale
    black: f32,       // in recorded units
    white: f32,       // 14-bit scale, relative to black
    demosaic: u32,    // 0 bilinear, 1 Malvar
    dark_row: i32,
    diso_gain: f32,
    diso_black: f32,  // black of the low ISO rows, where the high ISO has 0
    chroma: i32,      // 2, 3 or 5
    stripes: array<vec4f, 2>,
    gains: vec4f,     // rough white balance, only for demosaicing
}

const DARK_FRAME = 1u;
const STRIPES = 2u;
const DUAL_ISO = 4u;
const REPAIR = 8u;

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> bits_in: array<u32>;
@group(0) @binding(2) var<storage, read> dark: array<f32>;
@group(0) @binding(3) var<storage, read> mask: array<u32>;
@group(0) @binding(4) var<storage, read_write> offsets: array<f32>;
@group(0) @binding(5) var<storage, read> offsets_in: array<f32>;
@group(0) @binding(6) var src: texture_2d<f32>;
@group(0) @binding(7) var dst: texture_storage_2d<r32float, write>;
@group(0) @binding(8) var aux: texture_2d<f32>;
@group(0) @binding(9) var green: texture_2d<f32>;
@group(0) @binding(10) var half_rgb: texture_2d<f32>;
@group(0) @binding(11) var rgb_out: texture_storage_2d<rgba16float, write>;

fn inside(q: vec2i) -> bool { return all(q < p.size); }

// Mirrors at the borders, which keeps the Bayer phase.
fn mirror(q: vec2i) -> vec2i {
    let a = abs(q);
    let m = p.size - 1;
    return m - abs(m - a);
}

fn at(q: vec2i) -> f32 { return textureLoad(src, mirror(q), 0).r; }
fn put(q: vec2i, v: f32) { textureStore(dst, q, vec4f(v, 0.0, 0.0, 0.0)); }

// ---------------------------------------------------------------- unpacking

fn word16(i: u32) -> u32 { return (bits_in[i >> 1u] >> ((i & 1u) * 16u)) & 0xffffu; }

fn recorded(x: i32, y: i32) -> f32 {
    let i = u32(y * p.size.x + x);
    if p.bits == 16u { return f32(word16(i)); }
    let bit = i * p.bits;
    let w = bit >> 4u;
    let pair = (word16(w) << 16u) | word16(w + 1u);
    return f32((pair >> (32u - (bit & 15u) - p.bits)) & ((1u << p.bits) - 1u));
}

fn level(x: i32, y: i32) -> f32 {
    var v = (recorded(x, y) - p.black) * p.scale;
    if (p.flags & DARK_FRAME) != 0u { v -= dark[y * p.size.x + x]; }
    return v;
}

@compute @workgroup_size(8, 8)
fn unpack(@builtin(global_invocation_id) id: vec3u) {
    let q = vec2i(id.xy);
    if !inside(q) { return; }
    var v = level(q.x, q.y);
    // Column gain. Skipped near black, where it would only add rounding noise.
    if (p.flags & STRIPES) != 0u && v < p.white && level(q.x & ~7, q.y) > 64.0 {
        let c = q.x & 7;
        v = min(v * p.stripes[c >> 2u][c & 3], p.white);
    }
    put(q, v);
}

// ------------------------------------------------- focus and defective pixels

fn masked(q0: vec2i) -> bool {
    let q = mirror(q0);
    let i = u32(q.y * p.size.x + q.x);
    return ((mask[i >> 5u] >> (i & 31u)) & 1u) != 0u;
}

fn ev(v: f32) -> f32 { return log2(max(v, 1.0)); }

// Rebuilds a pixel from the nearest ones in the same colour. The pixels between
// them, which have the other colours, tell which of those are alike and
// how much brighter or darker it is here. Without that, repairs next to fine
// detail show as coloured dots. `repair` in gpu.rs does the same.
@compute @workgroup_size(8, 8)
fn fix_pixels(@builtin(global_invocation_id) id: vec3u) {
    let q = vec2i(id.xy);
    if !inside(q) { return; }
    if !masked(q) { put(q, textureLoad(src, q, 0).r); return; }

    // Rows two apart have different exposures in dual ISO: stay in the row.
    let dirs = select(4, 2, (p.flags & DUAL_ISO) != 0u);
    var step = array<vec2i, 4>(vec2i(1, 0), vec2i(-1, 0), vec2i(0, 1), vec2i(0, -1));
    let here = beside(q, dirs);
    // Keeps ratios sane in the noise.
    let e = 0.008 * p.white;
    var v = 0.0;
    var there = 0.0;
    var weight = 0.0;
    for (var i = 0; i < dirs; i++) {
        let n = q + 2 * step[i];
        if masked(n) { continue; }
        let b = beside(n, dirs);
        let w = 1.0 / (abs(b - here) + e);
        v += w * at(n);
        there += w * b;
        weight += w;
    }
    if weight == 0.0 {
        let far = select(vec2i(2, 2), vec2i(4, 0), dirs == 2);
        put(q, (at(q + far) + at(q - far)) * 0.5);
        return;
    }
    let ratio = max(here + e, e) / max(there / weight + e, e);
    put(q, min((v / weight + e) * ratio - e, p.white));
}

// Mean of the pixels right next to one, which have the other colours.
fn beside(q: vec2i, dirs: i32) -> f32 {
    let row = pair(q, vec2i(1, 0));
    return select(0.5 * (row + pair(q, vec2i(0, 1))), row, dirs == 2);
}

fn pair(q: vec2i, d: vec2i) -> f32 {
    let a = masked(q - d);
    let b = masked(q + d);
    // A repaired pixel is no guide, unless there is nothing else.
    return mix(at(q - d), at(q + d), select(0.5, select(0.0, 1.0, a), a != b));
}

// ------------------------------------------------------------- pattern noise

// Mean difference between each row or column and its smooth surroundings,
// ignoring detail. Columns use two entries (one per Bayer row), rows as well.
fn residual(q: vec2i, across: vec2i, sum: ptr<function, vec2f>) {
    let v = textureLoad(src, q, 0).r;
    let a = at(q - 2 * across);
    let b = at(q + 2 * across);
    let smooth_v = (a + b + at(q - 4 * across) + at(q + 4 * across) + at(q - 6 * across) + at(q + 6 * across)) / 6.0;
    let d = v - smooth_v;
    let limit = 24.0 + 0.04 * max(smooth_v, 0.0);
    if abs(a - b) < 3.0 * limit && abs(d) < 3.0 * limit && v < p.white * 0.9 {
        *sum += vec2f(clamp(d, -limit, limit), 1.0);
    }
}

@compute @workgroup_size(64)
fn noise_columns(@builtin(global_invocation_id) id: vec3u) {
    let x = i32(id.x);
    if x >= p.size.x { return; }
    for (var phase = 0; phase < 2; phase++) {
        var s = vec2f(0.0);
        for (var y = phase; y < p.size.y; y += 2) { residual(vec2i(x, y), vec2i(1, 0), &s); }
        offsets[2 * x + phase] = select(0.0, s.x / s.y, s.y > 32.0);
    }
}

@compute @workgroup_size(64)
fn noise_rows(@builtin(global_invocation_id) id: vec3u) {
    let y = i32(id.x);
    if y >= p.size.y { return; }
    for (var phase = 0; phase < 2; phase++) {
        var s = vec2f(0.0);
        for (var x = phase; x < p.size.x; x += 2) { residual(vec2i(x, y), vec2i(0, 1), &s); }
        offsets[2 * (p.size.x + y) + phase] = select(0.0, s.x / s.y, s.y > 32.0);
    }
}

@compute @workgroup_size(8, 8)
fn noise_apply(@builtin(global_invocation_id) id: vec3u) {
    let q = vec2i(id.xy);
    if !inside(q) { return; }
    let o = offsets_in[2 * q.x + (q.y & 1)] + offsets_in[2 * (p.size.x + q.y) + (q.x & 1)];
    put(q, textureLoad(src, q, 0).r - o);
}

// ------------------------------------------------------------------ dual ISO

// What the rows of the other exposure say about a pixel, and the highest value
// that went into it. The nearest of them is one row away and has green at or
// beside every pixel. Red and blue follow green, or thin edges get coloured.
fn across(q: vec2i) -> vec2f {
    let phase = (q.y - p.dark_row + 4) & 3;
    let near = select(1, -1, (phase & 1) == 0);
    // Mirroring at the border would land on a row of the same exposure.
    let first = q.y < 2;
    let last = q.y + 2 >= p.size.y;
    let k = q + vec2i(0, select(-2, 2, first));
    let f = q + vec2i(0, select(2, -2, last));
    let c = vec2f(at(k), at(f));
    let n = q + vec2i(0, near);
    if first || last || !inside(n) { return vec2f(0.5 * (c.x + c.y), max(c.x, c.y)); }
    let side = vec2i(1, 0);
    let gk = vec2f(at(k - side), at(k + side));
    let gf = vec2f(at(f - side), at(f + side));
    let gn = vec2f(at(n - side), at(n + side));
    // Along an upright edge, the pixels above and below in the same colour are
    // the better guess.
    let level = abs(gk.x - gk.y) + abs(gf.x - gf.y) + abs(gn.x - gn.y)
        + abs(c.x - 0.5 * (at(k - 2 * side) + at(k + 2 * side))) + abs(c.y - 0.5 * (at(f - 2 * side) + at(f + 2 * side)));
    let plumb = 2.0 * abs(c.x - c.y) + abs(gk.x - gf.x) + abs(gk.y - gf.y);
    let e = 0.004 * p.white;
    let upright = level * level / (level * level + plumb * plumb + e * e);
    // Green comes from the rows one and two away, on opposite sides.
    var guess: f32;
    var top = max(max(max(gk.x, gk.y), max(gf.x, gf.y)), max(c.x, c.y));
    if ((q.x + q.y) & 1) == 1 {
        guess = mix(0.5 * (gn.x + gn.y), select(c.x, c.y, near < 0), 1.0 / 3.0);
        top = max(top, max(gn.x, gn.y));
    } else {
        let g = at(n);
        let far = 0.5 * select(gk.x + gk.y, gf.x + gf.y, near < 0);
        // The offset keeps the ratio sane in the noise.
        let ratio = max(c.x + c.y + 2.0 * e, e) / max(0.5 * (gk.x + gk.y + gf.x + gf.y) + 2.0 * e, e);
        guess = (mix(g, far, 1.0 / 3.0) + e) * ratio - e;
        top = max(top, g);
    }
    return vec2f(mix(guess, 0.5 * (c.x + c.y), upright), top);
}

// How sure it is that light far beyond clipping falls on a pixel. Canon sensors
// read the sun as darker than white then: around 0.85, in all colours alike. No
// real colour looks like that, as sensors see far more green than red or blue.
fn sun(q: vec2i) -> f32 {
    let phase = (q.y - p.dark_row + 4) & 3;
    // The nearest pair of low ISO rows.
    var y = q.y - phase;
    if phase == 2 { y = q.y - 2; }
    if phase == 3 { y = q.y + 1; }
    if y < 0 { y += 4; }
    if y + 1 >= p.size.y { y -= 4; }
    var low = p.white;
    for (var i = -1; i <= 1; i++) {
        low = min(low, min(at(vec2i(q.x + i, y)), at(vec2i(q.x + i, y + 1))));
    }
    return smoothstep(0.70, 0.78, low / p.white);
}

// Rows alternate in pairs between a low and a high ISO. Everything is brought
// to the low ISO's scale. Shadows come from the clean high ISO rows, highlights
// from the low ISO rows, and midtones keep every row for full resolution.
@compute @workgroup_size(8, 8)
fn dual_iso(@builtin(global_invocation_id) id: vec3u) {
    let q = vec2i(id.xy);
    if !inside(q) { return; }
    let v = textureLoad(src, q, 0).r;
    // Neighbouring colours are treated alike, or the change would show as colour.
    let top = max(v, max(at(q - vec2i(1, 0)), at(q + vec2i(1, 0))));
    let other = across(q);
    let blown = sun(q);
    if ((q.y - p.dark_row + 4) & 3) >= 2 {
        let clipped = smoothstep(0.80, 0.95, top / p.white);
        put(q, mix(mix(v / p.diso_gain, other.x - p.diso_black, clipped), p.white, blown));
    } else {
        let clean = 1.0 - smoothstep(0.1, 0.5, top * p.diso_gain / p.white);
        let usable = 1.0 - smoothstep(0.80, 0.95, other.y / p.white);
        put(q, mix(mix(v - p.diso_black, other.x / p.diso_gain, clean * usable), p.white, blown));
    }
}

// What stands in for the merge when it is off: only the rows of the low ISO,
// with the ones between them interpolated. With both, the rows would show as
// lines, and as coloured bands that depend on the size of the window.
@compute @workgroup_size(8, 8)
fn dual_base(@builtin(global_invocation_id) id: vec3u) {
    let q = vec2i(id.xy);
    if !inside(q) { return; }
    if ((q.y - p.dark_row + 4) & 3) < 2 { put(q, textureLoad(src, q, 0).r); return; }
    let up = at(q + vec2i(0, select(-2, 2, q.y < 2)));
    let down = at(q + vec2i(0, select(2, -2, q.y + 2 >= p.size.y)));
    put(q, 0.5 * (up + down));
}

// ------------------------------------------------------------- chroma smooth

fn median(v: ptr<function, array<f32, 25>>, n: i32) -> f32 {
    // Selection sort up to the middle.
    for (var i = 0; i <= n / 2; i++) {
        var m = i;
        for (var j = i + 1; j < n; j++) { if (*v)[j] < (*v)[m] { m = j; } }
        let t = (*v)[i];
        (*v)[i] = (*v)[m];
        (*v)[m] = t;
    }
    return (*v)[n / 2];
}

fn lev(q: vec2i) -> f32 { return ev(at(q)); }

struct Chroma { dr: f32, db: f32, err: f32 }

// Median difference of red and blue from green, interpolated along one axis.
fn chroma_along(q: vec2i, vertical: bool) -> Chroma {
    var r: array<f32, 25>;
    var b: array<f32, 25>;
    var n = 0;
    var err = 0.0;
    let reach = select(1, 2, p.chroma == 5);
    for (var i = -reach; i <= reach; i++) {
        for (var j = -reach; j <= reach; j++) {
            if p.chroma == 2 && abs(i) + abs(j) == 2 { continue; }
            let c = q + 2 * vec2i(i, j);
            let g1 = lev(c + vec2i(1, 0));
            let g2 = lev(c + vec2i(0, 1));
            var g_r: vec2f;
            var g_b: vec2f;
            if vertical {
                g_r = vec2f(g2, lev(c + vec2i(0, -1)));
                g_b = vec2f(g1, lev(c + vec2i(1, 2)));
            } else {
                g_r = vec2f(g1, lev(c + vec2i(-1, 0)));
                g_b = vec2f(g2, lev(c + vec2i(2, 1)));
            }
            err += abs(g_r.x - g_r.y) + abs(g_b.x - g_b.y);
            r[n] = lev(c) - 0.5 * (g_r.x + g_r.y);
            b[n] = lev(c + 1) - 0.5 * (g_b.x + g_b.y);
            n++;
        }
    }
    return Chroma(median(&r, n), median(&b, n), err);
}

@compute @workgroup_size(8, 8)
fn chroma_smooth(@builtin(global_invocation_id) id: vec3u) {
    let q = 2 * vec2i(id.xy);
    if !inside(q + 1) { return; }
    let r0 = at(q);
    let b0 = at(q + 1);
    put(q + vec2i(1, 0), at(q + vec2i(1, 0)));
    put(q + vec2i(0, 1), at(q + vec2i(0, 1)));

    let h = chroma_along(q, false);
    let v = chroma_along(q, true);
    let g1 = lev(q + vec2i(1, 0));
    let g2 = lev(q + vec2i(0, 1));
    let g3 = lev(q + vec2i(-1, 0));
    let g4 = lev(q + vec2i(0, -1));
    let g5 = lev(q + vec2i(2, 1));
    let g6 = lev(q + vec2i(1, 2));
    var r = select(0.5 * (g1 + g3) + h.dr, 0.5 * (g2 + g4) + v.dr, v.err < h.err);
    var b = select(0.5 * (g2 + g5) + h.db, 0.5 * (g1 + g6) + v.db, v.err < h.err);
    // Near the noise floor picking a direction would draw false detail.
    if min(r0, b0) < 64.0 {
        r = 0.5 * (v.dr + h.dr) + 0.25 * (g1 + g2 + g3 + g4);
        b = 0.5 * (v.db + h.db) + 0.25 * (g1 + g2 + g5 + g6);
    }
    // Leave clipped pixels alone, and those too dark for logarithms.
    put(q, select(exp2(r), r0, r0 >= p.white || r0 < 4.0));
    put(q + 1, select(exp2(b), b0, b0 >= p.white || b0 < 4.0));
}

// ---------------------------------------------------------------- demosaicing

// Normalised so that clipping is 1. The small lift keeps noise below black
// positive, which the ratios in RCD need; it is taken off at the end.
//
// Interpolation assumes that the channels rise and fall together, so they are
// balanced first and set back afterwards.
const LIFT = 0.02;
const TOP = 16.0;
fn cfa(q: vec2i) -> f32 {
    return max(at(q) / p.white * p.gains[(q.x & 1) + (q.y & 1)] + LIFT, 0.0);
}

fn finish(q: vec2i, c: vec3f) {
    textureStore(rgb_out, q, vec4f((clamp(c, vec3f(0.0), vec3f(TOP)) - LIFT) / p.gains.rgb, 1.0));
}

// 0 red, 1 green on a red row, 2 green on a blue row, 3 blue
fn site(q: vec2i) -> i32 { return (q.x & 1) + 2 * (q.y & 1); }

@compute @workgroup_size(8, 8)
fn demosaic_simple(@builtin(global_invocation_id) id: vec3u) {
    let q = vec2i(id.xy);
    if !inside(q) { return; }
    let c = cfa(q);
    let n = cfa(q + vec2i(0, -1)); let s = cfa(q + vec2i(0, 1));
    let w = cfa(q + vec2i(-1, 0)); let e = cfa(q + vec2i(1, 0));
    let diag = cfa(q + vec2i(-1, -1)) + cfa(q + vec2i(1, -1)) + cfa(q + vec2i(-1, 1)) + cfa(q + vec2i(1, 1));
    var cross = 0.25 * (n + s + w + e);
    var corner = 0.25 * diag;
    var hor = 0.5 * (w + e);
    var ver = 0.5 * (n + s);
    if p.demosaic == 1u {
        let v2 = cfa(q + vec2i(0, -2)) + cfa(q + vec2i(0, 2));
        let h2 = cfa(q + vec2i(-2, 0)) + cfa(q + vec2i(2, 0));
        cross += (4.0 * c - v2 - h2) / 8.0;
        corner += (6.0 * c - 1.5 * (v2 + h2)) / 8.0;
        hor += (5.0 * c - h2 - diag + 0.5 * v2) / 8.0;
        ver += (5.0 * c - v2 - diag + 0.5 * h2) / 8.0;
    }
    var o: vec3f;
    switch site(q) {
        case 0: { o = vec3f(c, cross, corner); }
        case 1: { o = vec3f(hor, c, ver); }
        case 2: { o = vec3f(ver, c, hor); }
        default: { o = vec3f(corner, cross, c); }
    }
    finish(q, o);
}

// Ratio Corrected Demosaicing 2.3 by Luis Sanz Rodriguez, in four passes.
const EPS = 1e-5;
fn sq(x: f32) -> f32 { return x * x; }

fn high_pass(q: vec2i, d: vec2i) -> f32 {
    return sq((cfa(q - 3 * d) - cfa(q - d) - cfa(q + d) + cfa(q + 3 * d))
        - 3.0 * (cfa(q - 2 * d) + cfa(q + 2 * d)) + 6.0 * cfa(q));
}

// x: vertical/horizontal, y: diagonal direction, z: low-pass
@compute @workgroup_size(8, 8)
fn rcd_directions(@builtin(global_invocation_id) id: vec3u) {
    let q = vec2i(id.xy);
    if !inside(q) { return; }
    let dv = vec2i(0, 1); let dh = vec2i(1, 0);
    let v = max(1e-10, high_pass(q - dv, dv) + high_pass(q, dv) + high_pass(q + dv, dv));
    let h = max(1e-10, high_pass(q - dh, dh) + high_pass(q, dh) + high_pass(q + dh, dh));
    let dp = vec2i(1, 1); let dq = vec2i(1, -1);
    let s = max(1e-10, high_pass(q - dp, dp) + high_pass(q, dp) + high_pass(q + dp, dp));
    let t = max(1e-10, high_pass(q - dq, dq) + high_pass(q, dq) + high_pass(q + dq, dq));
    let low = 0.25 * cfa(q)
        + 0.125 * (cfa(q - dv) + cfa(q + dv) + cfa(q - dh) + cfa(q + dh))
        + 0.0625 * (cfa(q - dp) + cfa(q + dp) + cfa(q - dq) + cfa(q + dq));
    textureStore(rgb_out, q, vec4f(v / (v + h), s / (s + t), low, 0.0));
}

fn info(q: vec2i) -> vec4f { return textureLoad(aux, mirror(q), 0); }

// Picks whichever of the pixel and its neighbourhood is more decided.
fn decide(centre: f32, around: f32) -> f32 {
    return select(centre, around, abs(0.5 - centre) < abs(0.5 - around));
}
fn dir_vh(q: vec2i) -> f32 {
    return decide(info(q).x, 0.25 * (info(q + vec2i(-1, -1)).x + info(q + vec2i(1, -1)).x
        + info(q + vec2i(-1, 1)).x + info(q + vec2i(1, 1)).x));
}
fn dir_pq(q: vec2i) -> f32 {
    return decide(info(q).y, 0.25 * (info(q + vec2i(-1, -1)).y + info(q + vec2i(1, -1)).y
        + info(q + vec2i(-1, 1)).y + info(q + vec2i(1, 1)).y));
}

// x: gradient, y: estimate
fn green_from(q: vec2i, d: vec2i) -> vec2f {
    let c1 = cfa(q + d);
    let c2 = cfa(q + 2 * d);
    let grad = EPS + abs(c1 - cfa(q - d)) + abs(cfa(q) - c2) + abs(c1 - cfa(q + 3 * d)) + abs(c2 - cfa(q + 4 * d));
    let l0 = info(q).z;
    let l2 = info(q + 2 * d).z;
    return vec2f(grad, c1 * (1.0 + (l0 - l2) / (EPS + l0 + l2)));
}

fn balance(a: vec2f, b: vec2f) -> f32 { return (b.x * a.y + a.x * b.y) / (a.x + b.x); }

@compute @workgroup_size(8, 8)
fn rcd_green(@builtin(global_invocation_id) id: vec3u) {
    let q = vec2i(id.xy);
    if !inside(q) { return; }
    let s = site(q);
    if s == 1 || s == 2 { put(q, cfa(q)); return; }
    let v = balance(green_from(q, vec2i(0, -1)), green_from(q, vec2i(0, 1)));
    let h = balance(green_from(q, vec2i(-1, 0)), green_from(q, vec2i(1, 0)));
    put(q, clamp(mix(v, h, dir_vh(q)), 0.0, TOP));
}

fn g_at(q: vec2i) -> f32 { return textureLoad(green, mirror(q), 0).r; }

fn diagonal(q: vec2i, d: vec2i) -> vec2f {
    let c = cfa(q + d);
    let grad = EPS + abs(c - cfa(q - d)) + abs(c - cfa(q + 3 * d)) + abs(g_at(q) - g_at(q + 2 * d));
    return vec2f(grad, c - g_at(q + d));
}

// Completes red and blue pixels; green pixels only pass their value on.
@compute @workgroup_size(8, 8)
fn rcd_diagonal(@builtin(global_invocation_id) id: vec3u) {
    let q = vec2i(id.xy);
    if !inside(q) { return; }
    let s = site(q);
    let g = g_at(q);
    if s == 1 || s == 2 { textureStore(rgb_out, q, vec4f(0.0, g, 0.0, 1.0)); return; }
    let a = balance(diagonal(q, vec2i(-1, -1)), diagonal(q, vec2i(1, 1)));
    let b = balance(diagonal(q, vec2i(1, -1)), diagonal(q, vec2i(-1, 1)));
    let other = clamp(g + mix(a, b, dir_pq(q)), 0.0, TOP);
    let own = cfa(q);
    textureStore(rgb_out, q, vec4f(select(other, own, s == 0), g, select(own, other, s == 0), 1.0));
}

fn part(q: vec2i) -> vec3f { return textureLoad(half_rgb, mirror(q), 0).rgb; }

struct Pair { grad: vec2f, est: vec2f }

fn straight(q: vec2i, d: vec2i) -> Pair {
    let c1 = part(q + d);
    let back = part(q - d);
    let c3 = part(q + 3 * d);
    let grad = EPS + abs(g_at(q) - g_at(q + 2 * d)) + abs(c1.rb - back.rb) + abs(c1.rb - c3.rb);
    return Pair(grad, c1.rb - c1.g);
}

fn balance2(a: Pair, b: Pair) -> vec2f { return (b.grad * a.est + a.grad * b.est) / (a.grad + b.grad); }

@compute @workgroup_size(8, 8)
fn rcd_finish(@builtin(global_invocation_id) id: vec3u) {
    let q = vec2i(id.xy);
    if !inside(q) { return; }
    let s = site(q);
    if s == 0 || s == 3 { finish(q, part(q)); return; }
    let v = balance2(straight(q, vec2i(0, -1)), straight(q, vec2i(0, 1)));
    let h = balance2(straight(q, vec2i(-1, 0)), straight(q, vec2i(1, 0)));
    let g = g_at(q);
    let rb = max(g + mix(v, h, dir_vh(q)), vec2f(0.0));
    finish(q, vec3f(rb.x, g, rb.y));
}

// ---------------------------------------------------------------- half size

// For slow graphics cards while a clip plays: straight from the recorded bits
// to one pixel for each cell of four, with nothing stored in between. The width
// is even here.
//
// Each kind of clip gets a program of its own through these constants. The
// compilers for small graphics chips make large programs slow even where most of
// their code is skipped.

const MERGE = 1u;
const BASE = 2u;
// What to do with dual ISO, 0 for clips with one exposure.
override DUAL = 0u;
// Two samples in each word, and nothing to repair or to correct.
override PLAIN = false;

fn dead(q: vec2i) -> bool {
    let i = u32(q.y * p.size.x + q.x);
    return ((mask[i >> 5u] >> (i & 31u)) & 1u) != 0u;
}

// The method of `fix_pixels`, from the recorded bits.
fn patched(q: vec2i) -> f32 {
    let dirs = select(4, 2, (p.flags & DUAL_ISO) != 0u);
    var step = array<vec2i, 4>(vec2i(1, 0), vec2i(-1, 0), vec2i(0, 1), vec2i(0, -1));
    let here = level_beside(q, dirs);
    let e = 0.008 * p.white;
    var v = 0.0;
    var there = 0.0;
    var weight = 0.0;
    for (var i = 0; i < dirs; i++) {
        let n = mirror(q + 2 * step[i]);
        if dead(n) { continue; }
        let b = level_beside(n, dirs);
        let w = 1.0 / (abs(b - here) + e);
        v += w * level(n.x, n.y);
        there += w * b;
        weight += w;
    }
    if weight == 0.0 { return level(q.x, q.y); }
    let ratio = max(here + e, e) / max(there / weight + e, e);
    return min((v / weight + e) * ratio - e, p.white);
}

fn level_beside(q: vec2i, dirs: i32) -> f32 {
    let row = level_pair(q, vec2i(1, 0));
    if dirs == 2 { return row; }
    return 0.5 * (row + level_pair(q, vec2i(0, 1)));
}

fn level_pair(q: vec2i, d: vec2i) -> f32 {
    let m = mirror(q - d);
    let n = mirror(q + d);
    let a = dead(m);
    let b = dead(n);
    return mix(level(m.x, m.y), level(n.x, n.y), select(0.5, select(0.0, 1.0, a), a != b));
}

// Red, both greens and blue of the cell that begins at q.
fn cell(q: vec2i) -> vec4f {
    let i = u32(q.y * p.size.x + q.x);
    let below = i + u32(p.size.x);
    var v: vec4f;
    if PLAIN || (p.bits == 16u && (p.flags & DARK_FRAME) == 0u) {
        let a = bits_in[i >> 1u];
        let b = bits_in[below >> 1u];
        v = (vec4f(vec4u(a & 0xffffu, a >> 16u, b & 0xffffu, b >> 16u)) - p.black) * p.scale;
    } else {
        v = vec4f(level(q.x, q.y), level(q.x + 1, q.y), level(q.x, q.y + 1), level(q.x + 1, q.y + 1));
    }
    if !PLAIN && (p.flags & REPAIR) != 0u {
        let bad = ((mask[i >> 5u] >> (i & 31u)) & 3u) | (((mask[below >> 5u] >> (below & 31u)) & 3u) << 2u);
        if bad != 0u {
            for (var k = 0; k < 4; k++) {
                if ((bad >> u32(k)) & 1u) != 0u { v[k] = patched(q + vec2i(k & 1, k >> 1u)); }
            }
        }
    }
    return v;
}

// The highest value in each row of a cell, or in all of it if both rows have
// the same exposure.
fn tops(v: vec4f, alike: bool) -> vec4f {
    let t = max(v.xz, v.yw);
    return select(t.xxyy, vec4f(max(t.x, t.y)), alike);
}

// The same idea as `dual_iso`, without looking for edges: the cells above and
// below have the other exposure everywhere.
fn merged(v: vec4f, up: vec4f, down: vec4f, rows: vec2<bool>) -> vec4f {
    let other = 0.5 * (up + down);
    let high = rows.xxyy;
    let alike = rows.x == rows.y;
    let top = tops(v, alike);
    let other_top = tops(max(up, down), alike);

    let from_high = mix(v / p.diso_gain, other - p.diso_black, smoothstep(vec4f(0.80), vec4f(0.95), top / p.white));
    let clean = 1.0 - smoothstep(vec4f(0.1), vec4f(0.5), top * p.diso_gain / p.white);
    let usable = 1.0 - smoothstep(vec4f(0.80), vec4f(0.95), other_top / p.white);
    let from_low = mix(v - p.diso_black, other / p.diso_gain, clean * usable);
    // See `sun`.
    let low = select(v, other, high);
    let blown = smoothstep(0.70, 0.78, min(min(low.x, low.y), min(low.z, low.w)) / p.white);
    return mix(select(from_low, from_high, high), vec4f(p.white), blown);
}

@compute @workgroup_size(8, 8)
fn half_size(@builtin(global_invocation_id) id: vec3u) {
    let q = 2 * vec2i(id.xy);
    if !inside(q + 1) { return; }
    var v = cell(q);
    if DUAL != 0u {
        // Which rows have the high ISO.
        let rows = ((vec2i(q.y, q.y + 1) - p.dark_row + 4) & vec2i(3)) >= vec2i(2);
        if DUAL == MERGE || any(rows) {
            let up = cell(q + vec2i(0, select(-2, 2, q.y < 2)));
            let down = cell(q + vec2i(0, select(2, -2, q.y + 3 >= p.size.y)));
            if DUAL == MERGE {
                v = merged(v, up, down, rows);
            } else {
                v = select(v, 0.5 * (up + down), rows.xxyy);
            }
        }
    }
    if !PLAIN && (p.flags & STRIPES) != 0u {
        let c = q.x & 7;
        let g = vec2f(p.stripes[c >> 2u][c & 3], p.stripes[(c + 1) >> 2u][(c + 1) & 3]);
        v = select(v, min(v * g.xyxy, vec4f(p.white)), v > vec4f(64.0) & v < vec4f(p.white));
    }
    let o = vec3f(v.x, 0.5 * (v.y + v.z), v.w) / p.white;
    textureStore(rgb_out, vec2i(id.xy), vec4f(clamp(o, vec3f(-LIFT), vec3f(TOP)), 1.0));
}
