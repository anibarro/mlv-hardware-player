// Turns the finished picture into planar video, four bytes per word: all luma,
// then blue and red difference at half size. Limited range. Chroma sits
// between the rows, on the left column.

struct Params {
    size: vec2u,
    spare: vec2u,
    y: vec4f,
    cb: vec4f,
    cr: vec4f,
}

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var<storage, read_write> out: array<u32>;

const ROW: u32 = 1024u;

fn px(x: u32, y: u32) -> vec3f { return textureLoad(picture, vec2u(x, y), 0).rgb; }

fn value(i: u32) -> u32 {
    let luma = p.size.x * p.size.y;
    if i < luma {
        return u32(dot(p.y.rgb, px(i % p.size.x, i / p.size.x)) + 16.5);
    }
    let half = p.size / 2u;
    let j = (i - luma) % (half.x * half.y);
    let k = select(p.cb.rgb, p.cr.rgb, i - luma >= half.x * half.y);
    let x = j % half.x * 2u;
    let y = j / half.x * 2u;
    return u32(dot(k, px(x, y) + px(x, y + 1u)) * 0.5 + 128.5);
}

@compute @workgroup_size(64)
fn i420(@builtin(global_invocation_id) id: vec3u) {
    let word = id.y * ROW * 64u + id.x;
    if word >= arrayLength(&out) { return; }
    var v = 0u;
    for (var b = 0u; b < 4u; b++) {
        let i = word * 4u + b;
        if i < p.size.x * p.size.y / 2u * 3u { v |= value(i) << (b * 8u); }
    }
    out[word] = v;
}
