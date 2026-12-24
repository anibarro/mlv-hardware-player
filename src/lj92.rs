//! Lossless JPEG (ITU T.81 process 14, SOF3), the compression used by Magic
//! Lantern's lossless raw modes. Also holds a small encoder for test clips.

use std::cell::RefCell;

/// Bits looked at to resolve a code and the difference after it in one step.
const PEEK: u32 = 13;
/// Marks a table entry that needs [`Huff::slow`].
const SLOW: u32 = 0x80;

/// One Huffman table, unpacked for speed.
#[derive(PartialEq)]
struct Huff {
    /// By the next `PEEK` bits: difference << 16 | bits used by code and difference.
    fast: Box<[u32; 1 << PEEK]>,
    /// By the next 16 bits: code length << 8 | difference category.
    codes: Vec<u16>,
    /// Most bits a code and its difference can take.
    longest: u32,
}

impl Huff {
    fn parse(seg: &[u8]) -> Option<(usize, Huff, usize)> {
        let id = (*seg.first()? & 15) as usize;
        let counts = seg.get(1..17)?;
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        let vals = seg.get(17..17 + total)?;
        let mut codes = vec![0u16; 1 << 16];
        let (mut at, mut k, mut longest) = (0usize, 0, 1);
        for (i, &c) in counts.iter().enumerate() {
            let span = 1 << (15 - i);
            for _ in 0..c {
                if at + span > codes.len() || vals[k] > 16 {
                    return None;
                }
                codes[at..at + span].fill(((i as u16 + 1) << 8) | vals[k] as u16);
                longest = longest.max(i as u32 + 1 + vals[k] as u32 % 16);
                at += span;
                k += 1;
            }
        }
        let mut h = Huff { fast: Box::new([SLOW; 1 << PEEK]), codes, longest };
        for i in 0..1 << PEEK {
            if let Some((diff, used)) = h.slow((i as u64) << (64 - PEEK)).filter(|e| e.1 <= PEEK) {
                h.fast[i] = (diff as u32) << 16 | used;
            }
        }
        Some((id, h, 17 + total))
    }

    /// The difference at the top of `acc`, modulo 2^16, and the bits it used.
    /// Needs 31 valid bits.
    #[inline(always)]
    fn diff(&self, acc: u64) -> Option<(u16, u32)> {
        let e = self.fast[(acc >> (64 - PEEK)) as usize];
        if e & SLOW == 0 { Some(((e >> 16) as u16, e & 63)) } else { self.slow(acc) }
    }

    #[inline(never)]
    fn slow(&self, acc: u64) -> Option<(u16, u32)> {
        let e = self.codes[(acc >> 48) as usize];
        let (len, ssss) = ((e >> 8) as u32, (e & 255) as u32);
        match (len, ssss) {
            (0, _) => None,
            (_, 0) => Some((0, len)),
            (_, 16) => Some((32768, len)),
            _ => {
                let v = ((acc << len) >> (64 - ssss)) as i32;
                let v = if v < 1 << (ssss - 1) { v - (1 << ssss) + 1 } else { v };
                Some((v as u16, len + ssss))
            }
        }
    }
}

/// Zero bytes kept after the data so that reads need no special case at the end.
const PADDING: usize = 32;

/// Copies the image data up to the next marker, without the zero that follows
/// each 0xFF byte.
fn unstuff(d: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(d.len() + PADDING);
    let mut p = 0;
    while p < d.len() {
        let rest = &d[p..];
        // Eight bytes at a time while none of them is 0xFF.
        let clean = rest
            .chunks_exact(8)
            .take_while(|c| {
                let inv = !u64::from_ne_bytes((*c).try_into().unwrap());
                inv.wrapping_sub(0x0101_0101_0101_0101) & !inv & 0x8080_8080_8080_8080 == 0
            })
            .count()
            * 8;
        let run = clean + rest[clean..].iter().take_while(|&&b| b != 0xff).count();
        out.extend_from_slice(&rest[..run]);
        p += run;
        if d.get(p + 1) != Some(&0) {
            break;
        }
        out.push(0xff);
        p += 2;
    }
    out.resize(out.len() + PADDING, 0);
}

/// The 57 or more bits from bit `p` on, at the top of the result.
#[inline(always)]
fn bits_at(d: &[u8], p: usize) -> u64 {
    let b: [u8; 8] = d[p >> 3..][..8].try_into().unwrap();
    u64::from_be_bytes(b) << (p & 7)
}

/// Places in the data that are decoded side by side. One place alone leaves a
/// processor core mostly idle, as each code has to wait for the one before it.
const LANES: usize = 4;
/// Distance between those places.
const STRETCH: usize = 8 * 8192;
/// Most samples a lane decodes in one go.
const LANE_ROOM: usize = STRETCH / 4;
/// Codes within which a lane that began in the middle of one must have found
/// the real boundaries. It takes a handful as a rule.
const SETTLE: usize = 64;

/// Memory each decoding thread keeps from frame to frame.
struct Scratch {
    data: Vec<u8>,
    lanes: [Box<[u16; LANE_ROOM]>; LANES],
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch {
        data: vec![],
        lanes: std::array::from_fn(|_| vec![0; LANE_ROOM].into_boxed_slice().try_into().unwrap()),
    });
}

/// Decodes from `LANES` positions at once until one of them reaches its end.
/// Returns the samples decoded in each lane, from `done` on.
fn run_lanes<const PAIRS: bool>(
    d: &[u8],
    h: &Huff,
    at: &mut [usize; LANES],
    end: &[usize; LANES],
    lanes: &mut [Box<[u16; LANE_ROOM]>; LANES],
    done: usize,
) -> usize {
    let mut i = done;
    let mut p = *at;
    'all: while i + 1 < LANE_ROOM && (0..LANES).all(|k| p[k] < end[k]) {
        for k in 0..LANES {
            let mut acc = bits_at(d, p[k]);
            // An impossible code: leave it to the caller to find out if it is real.
            let Some((a, used)) = h.diff(acc) else { break 'all };
            // Two of the longest codes may not fit in what was read.
            acc = if PAIRS { acc << used } else { bits_at(d, p[k] + used as usize) };
            let Some((b, more)) = h.diff(acc) else { break 'all };
            lanes[k][i] = a;
            lanes[k][i + 1] = b;
            p[k] += (used + more) as usize;
        }
        i += 2;
        *at = p;
    }
    i
}

/// Turns differences into samples, row by row as they become complete.
struct Rows {
    out: Vec<u16>,
    filled: usize,
    /// Rows finished.
    y: usize,
    w: usize,
    nc: usize,
    pred: u8,
    base: u16,
}

impl Rows {
    fn full(&self) -> bool {
        self.filled == self.out.len()
    }

    fn push(&mut self, diffs: &[u16]) {
        let n = diffs.len().min(self.out.len() - self.filled);
        self.out[self.filled..self.filled + n].copy_from_slice(&diffs[..n]);
        self.filled += n;
    }

    fn finish_rows(&mut self) {
        while (self.y + 1) * self.w <= self.filled {
            self.finish_row();
            self.y += 1;
        }
    }

    fn finish_row(&mut self) {
        let (y, w, nc) = (self.y, self.w, self.nc);
        let (above, rest) = self.out.split_at_mut(y * w);
        let up = if y > 0 { &above[(y - 1) * w..] } else { &[][..] };
        let row = &mut rest[..w];
        for c in 0..nc {
            row[c] = row[c].wrapping_add(if y == 0 { self.base } else { up[c] });
        }
        // The first row always predicts from the left.
        match if y == 0 { 1 } else { self.pred } {
            1 if nc == 2 => {
                let (mut l0, mut l1) = (row[0], row[1]);
                for px in row[2..].chunks_exact_mut(2) {
                    l0 = l0.wrapping_add(px[0]);
                    l1 = l1.wrapping_add(px[1]);
                    px[0] = l0;
                    px[1] = l1;
                }
            }
            1 => {
                for x in nc..w {
                    row[x] = row[x].wrapping_add(row[x - nc]);
                }
            }
            p => {
                for x in nc..w {
                    let (a, u, ul) = (row[x - nc] as i32, up[x] as i32, up[x - nc] as i32);
                    let px = match p {
                        2 => u,
                        3 => ul,
                        4 => a + u - ul,
                        5 => a + ((u - ul) >> 1),
                        6 => u + ((a - ul) >> 1),
                        _ => (a + u) >> 1,
                    };
                    row[x] = row[x].wrapping_add(px as u16);
                }
            }
        }
    }
}

/// Decodes into a flat list of samples in stream order. Canon stores each Bayer
/// row as two interleaved components, so this is also the sensor's row order.
pub fn decode(d: &[u8]) -> Result<Vec<u16>, String> {
    let bad = |what: &str| format!("damaged lossless frame ({what})");
    let start = d.windows(2).take(64).position(|w| w == [0xff, 0xd8]).ok_or_else(|| bad("no start marker"))?;
    let mut p = start + 2;
    let mut tables: [Option<Huff>; 4] = [const { None }; 4];
    let mut frame = None;
    loop {
        while d.get(p) == Some(&0xff) && d.get(p + 1) == Some(&0xff) {
            p += 1;
        }
        let head = d.get(p..p + 4).ok_or_else(|| bad("truncated header"))?;
        if head[0] != 0xff {
            return Err(bad("bad marker"));
        }
        let len = u16::from_be_bytes([head[2], head[3]]) as usize;
        let seg = d.get(p + 4..p + 2 + len.max(2)).ok_or_else(|| bad("truncated header"))?;
        p += 2 + len.max(2);
        match head[1] {
            0xc4 => {
                let mut s = seg;
                while !s.is_empty() {
                    let (id, h, used) = Huff::parse(s).ok_or_else(|| bad("Huffman table"))?;
                    *tables.get_mut(id).ok_or_else(|| bad("Huffman table"))? = Some(h);
                    s = &s[used..];
                }
            }
            0xc3 => {
                if seg.len() < 6 {
                    return Err(bad("frame header"));
                }
                let be = |i: usize| u16::from_be_bytes([seg[i], seg[i + 1]]) as usize;
                frame = Some((seg[0] as u32, be(1), be(3), seg[5] as usize));
            }
            0xda => {
                let (bits, h, w, nc) = frame.ok_or_else(|| bad("no frame header"))?;
                if !(1..=4).contains(&nc)
                    || !(2..=16).contains(&bits)
                    || w == 0
                    || h == 0
                    || w * nc * h > 1 << 28
                    || seg.len() < 1 + 2 * nc + 3
                    || seg[0] as usize != nc
                {
                    return Err(bad("scan header"));
                }
                let mut huff = vec![];
                for c in 0..nc {
                    let id = (seg[2 + 2 * c] >> 4) as usize;
                    huff.push(tables.get(id).and_then(|t| t.as_ref()).ok_or_else(|| bad("missing table"))?);
                }
                let pred = seg[1 + 2 * nc];
                let shift = (seg[3 + 2 * nc] & 15) as u32;
                if shift >= bits {
                    return Err(bad("scan header"));
                }
                return scan(&d[p..], &huff, w * nc, h, nc, pred, bits, shift).ok_or_else(|| bad("image data"));
            }
            0xd9 => return Err(bad("no image data")),
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn scan(d: &[u8], huff: &[&Huff], w: usize, h: usize, nc: usize, pred: u8, bits: u32, shift: u32) -> Option<Vec<u16>> {
    if !(1..=7).contains(&pred) {
        return None;
    }
    let base = 1u16 << (bits - shift - 1);
    let mut rows = Rows { out: vec![0; w * h], filled: 0, y: 0, w, nc, pred, base };
    SCRATCH.with_borrow_mut(|s| {
        unstuff(d, &mut s.data);
        // Lanes don't know which component they start in.
        if huff.iter().all(|t| *t == huff[0]) { scan_lanes(s, huff[0], &mut rows) } else { scan_plain(&s.data, huff, &mut rows) }
    })?;
    if shift > 0 {
        rows.out.iter_mut().for_each(|v| *v <<= shift);
    }
    Some(rows.out)
}

/// Whether bit `p` is so far past the end that the frame must have been cut short.
fn cut_short(d: &[u8], p: usize) -> bool {
    p > (d.len() - PADDING) * 8 + 64
}

fn scan_plain(d: &[u8], huff: &[&Huff], rows: &mut Rows) -> Option<()> {
    let mut p = 0;
    while !rows.full() {
        for h in huff {
            let (v, used) = h.diff(bits_at(d, p))?;
            rows.push(&[v]);
            p += used as usize;
            if cut_short(d, p) {
                return None;
            }
        }
        rows.finish_rows();
    }
    Some(())
}

/// Decodes several places of the data at once. All but the first lane start
/// blindly, probably in the middle of a code, and read nonsense until they
/// happen to hit a real boundary. From there on they are right, so once the
/// lane before arrives at a boundary they share, the rest can be used as is.
fn scan_lanes(s: &mut Scratch, h: &Huff, rows: &mut Rows) -> Option<()> {
    let d = &s.data[..];
    let end = (d.len() - PADDING) * 8;
    // Everything before `p` is decoded for certain.
    let mut p = 0;
    while !rows.full() {
        let stretch = (end.saturating_sub(p) / LANES).min(STRETCH);
        // Boundaries that each lane saw first.
        let mut seen = [[usize::MAX; SETTLE]; LANES];
        let mut used = 0;
        let mut at: [usize; LANES] = std::array::from_fn(|k| p + k * stretch);
        if stretch >= SETTLE * 64 {
            let stop = std::array::from_fn(|k| p + (k + 1) * stretch);
            let ready = (0..LANES).all(|k| {
                (0..SETTLE).all(|i| {
                    seen[k][i] = at[k];
                    let Some((v, n)) = h.diff(bits_at(d, at[k])) else { return false };
                    s.lanes[k][i] = v;
                    at[k] += n as usize;
                    true
                })
            });
            if ready {
                used = if h.longest <= 28 {
                    run_lanes::<true>(d, h, &mut at, &stop, &mut s.lanes, SETTLE)
                } else {
                    run_lanes::<false>(d, h, &mut at, &stop, &mut s.lanes, SETTLE)
                };
                rows.push(&s.lanes[0][..used]);
                p = at[0];
            }
        }
        // Go on one by one to where the next lane takes over.
        let mut next = if used > 0 { 1 } else { LANES };
        let mut i = 0;
        let mut single = 0;
        while !rows.full() && (next < LANES || (used == 0 && single < STRETCH / 8)) {
            if next < LANES {
                while i < SETTLE && seen[next][i] < p {
                    i += 1;
                }
                if i == SETTLE {
                    // Never fell into step. The one after it may have.
                    (next, i) = (next + 1, 0);
                    continue;
                }
                if seen[next][i] == p {
                    rows.push(&s.lanes[next][i..used]);
                    p = at[next];
                    (next, i) = (next + 1, 0);
                    continue;
                }
            }
            let (v, n) = h.diff(bits_at(d, p))?;
            rows.push(&[v]);
            p += n as usize;
            if cut_short(d, p) {
                return None;
            }
            single += 1;
        }
        rows.finish_rows();
    }
    Some(())
}

/// Encodes `w`x`h` samples as `nc` interleaved components with one flat
/// Huffman table. Meant for test clips, not for good compression.
pub fn encode(px: &[u16], w: usize, h: usize, nc: usize, pred: u8, bits: u8) -> Vec<u8> {
    assert!(w.is_multiple_of(nc) && px.len() == w * h);
    let mut o = vec![0xff, 0xd8, 0xff, 0xc4, 0, 19 + 17, 0];
    // 15 codes of 4 bits, 2 of 5 bits... keep all-ones unused as the standard requires.
    let mut counts = [0u8; 16];
    counts[3] = 14;
    counts[4] = 3;
    o.extend(counts);
    o.extend([4, 5, 6, 3, 7, 2, 8, 1, 0, 9, 10, 11, 12, 13, 14, 15, 16]);
    let mut codes = [(0u32, 0u32); 17];
    for i in 0..14 {
        codes[o[o.len() - 17 + i] as usize] = (i as u32, 4);
    }
    for i in 0..3 {
        codes[o[o.len() - 3 + i] as usize] = (28 + i as u32, 5);
    }
    o.extend([0xff, 0xc3, 0, 8 + 3 * nc as u8, bits]);
    o.extend((h as u16).to_be_bytes());
    o.extend(((w / nc) as u16).to_be_bytes());
    o.push(nc as u8);
    for c in 0..nc as u8 {
        o.extend([c, 0x11, 0]);
    }
    o.extend([0xff, 0xda, 0, 6 + 2 * nc as u8, nc as u8]);
    for c in 0..nc as u8 {
        o.extend([c, 0]);
    }
    o.extend([pred, 0, 0]);

    let (mut acc, mut n) = (0u64, 0u32);
    let mut put = |v: u32, len: u32, o: &mut Vec<u8>| {
        acc = acc << len | v as u64;
        n += len;
        while n >= 8 {
            n -= 8;
            let b = (acc >> n) as u8;
            o.push(b);
            if b == 0xff {
                o.push(0);
            }
        }
    };
    for y in 0..h {
        for x in 0..w {
            let at = |dx: usize, dy: usize| px[(y - dy) * w + x - dx] as i32;
            let p = match (x < nc, y == 0) {
                (true, true) => 1 << (bits - 1),
                (true, false) => at(0, 1),
                (false, true) => at(nc, 0),
                _ => match pred {
                    1 => at(nc, 0),
                    2 => at(0, 1),
                    3 => at(nc, 1),
                    4 => at(nc, 0) + at(0, 1) - at(nc, 1),
                    5 => at(nc, 0) + ((at(0, 1) - at(nc, 1)) >> 1),
                    6 => at(0, 1) + ((at(nc, 0) - at(nc, 1)) >> 1),
                    _ => (at(nc, 0) + at(0, 1)) >> 1,
                },
            };
            let d = (at(0, 0) - p) as i16 as i32;
            let (d, ssss) = if d == -32768 { (0, 16) } else { (d, 32 - d.unsigned_abs().leading_zeros()) };
            let (code, len) = codes[ssss as usize];
            put(code, len, &mut o);
            if ssss > 0 && ssss < 16 {
                put(if d < 0 { d + (1 << ssss) - 1 } else { d } as u32, ssss, &mut o);
            }
        }
    }
    put(0x7f, 7, &mut o);
    o.extend([0xff, 0xd9]);
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, max: u32) -> Vec<u16> {
        let mut s = 1u32;
        (0..n)
            .map(|i| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                // Mix smooth areas with full-range jumps.
                if i % 97 < 80 { (2048 + i as u32 % 50 + (s >> 28)) as u16 } else { ((s >> 8) % max) as u16 }
            })
            .collect()
    }

    #[test]
    fn round_trip_every_predictor() {
        for bits in [10u8, 12, 14, 16] {
            let px = noise(96 * 31, 1 << bits);
            for pred in 1..=7 {
                for nc in [1, 2, 4] {
                    let enc = encode(&px, 96, 31, nc, pred, bits);
                    assert!(decode(&enc).unwrap() == px, "bits {bits} pred {pred} nc {nc}");
                }
            }
        }
    }

    /// Big enough to be decoded in lanes, which small frames are not.
    #[test]
    fn big_frames_round_trip() {
        for (pred, nc, bits) in [(1, 2, 14), (1, 1, 12), (6, 2, 14), (7, 4, 16)] {
            let px = noise(1920 * 400, 1 << bits);
            let enc = encode(&px, 1920, 400, nc, pred, bits);
            assert!(enc.len() > 4 * STRETCH / 8, "too small to matter");
            assert!(decode(&enc).unwrap() == px, "bits {bits} pred {pred} nc {nc}");
            assert!(decode(&enc[..enc.len() / 2]).is_err());
        }
    }

    #[test]
    fn components_can_have_their_own_tables() {
        let px = noise(96 * 31, 1 << 14);
        let mut enc = encode(&px, 96, 31, 2, 1, 14);
        // The same table again as number 1, with its last code left out.
        let mut second = enc[2..2 + 2 + 19 + 17].to_vec();
        second[4] = 1;
        second[3] -= 1;
        second[5 + 4] -= 1;
        second.pop();
        let scan = enc.windows(2).position(|w| w == [0xff, 0xda]).unwrap();
        enc[scan + 8] = 0x10;
        enc.splice(2..2, second);
        assert!(decode(&enc).unwrap() == px);
    }

    #[test]
    fn damaged_input_is_an_error_not_a_panic() {
        let px = noise(64 * 64, 1 << 14);
        let enc = encode(&px, 64, 64, 2, 1, 14);
        assert!(decode(&enc[..enc.len() / 2]).is_err());
        for i in 0..enc.len() {
            let mut e = enc.clone();
            e[i] ^= 0xa5;
            let _ = decode(&e);
            let _ = decode(&enc[..i]);
        }
    }
}
