//! Lossless JPEG (ITU T.81 process 14, SOF3), the compression used by Magic
//! Lantern's lossless raw modes. Also holds a small encoder for test clips.

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
    /// Zero bits invented after the end of the data.
    pad: u32,
}

impl Bits<'_> {
    #[inline(always)]
    fn refill(&mut self) {
        if self.n > 32 {
            return;
        }
        if let Some(w) = self.d.get(self.pos..self.pos + 4) {
            let w = u32::from_be_bytes(w.try_into().unwrap());
            // Fast path: no 0xFF byte in the next four, so nothing to unstuff.
            let inv = !w;
            if inv.wrapping_sub(0x0101_0101) & !inv & 0x8080_8080 == 0 {
                self.acc = self.acc << 32 | w as u64;
                self.n += 32;
                self.pos += 4;
                return;
            }
        }
        while self.n <= 48 {
            let byte = match self.d.get(self.pos) {
                Some(0xff) if self.d.get(self.pos + 1) == Some(&0) => {
                    self.pos += 2;
                    0xff
                }
                // A marker ends the scan.
                Some(0xff) | None => {
                    self.pad += 8;
                    0
                }
                Some(&b) => {
                    self.pos += 1;
                    b
                }
            };
            self.acc = self.acc << 8 | byte as u64;
            self.n += 8;
        }
    }

    #[inline(always)]
    fn peek16(&self) -> usize {
        (self.acc >> (self.n - 16)) as usize & 0xffff
    }
}

/// 16-bit prefix lookup: code length << 8 | difference category.
struct Huff(Vec<u16>);

impl Huff {
    fn parse(seg: &[u8]) -> Option<(usize, Huff, usize)> {
        let id = (*seg.first()? & 15) as usize;
        let counts = seg.get(1..17)?;
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        let vals = seg.get(17..17 + total)?;
        let mut t = vec![0u16; 1 << 16];
        let (mut at, mut k) = (0usize, 0);
        for (i, &c) in counts.iter().enumerate() {
            let span = 1 << (15 - i);
            for _ in 0..c {
                if at + span > t.len() || vals[k] > 16 {
                    return None;
                }
                t[at..at + span].fill(((i as u16 + 1) << 8) | vals[k] as u16);
                at += span;
                k += 1;
            }
        }
        Some((id, Huff(t), 17 + total))
    }

    #[inline(always)]
    fn diff(&self, b: &mut Bits) -> Option<i32> {
        b.refill();
        let e = self.0[b.peek16()];
        let (len, ssss) = ((e >> 8) as u32, (e & 255) as u32);
        if len == 0 {
            return None;
        }
        b.n -= len;
        if ssss == 0 {
            return Some(0);
        }
        if ssss == 16 {
            return Some(32768);
        }
        // refill() guarantees at least 33 bits, a code and its bits need 31.
        b.n -= ssss;
        let v = (b.acc >> b.n) as i32 & ((1 << ssss) - 1);
        Some(if v < 1 << (ssss - 1) { v - (1 << ssss) + 1 } else { v })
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
    let mut out = vec![0u16; w * h];
    let mut b = Bits { d, pos: 0, acc: 0, n: 0, pad: 0 };
    let base = 1i32 << (bits - shift - 1);
    for y in 0..h {
        let (above, rest) = out.split_at_mut(y * w);
        let up = if y > 0 { &above[(y - 1) * w..] } else { &[][..] };
        let row = &mut rest[..w];
        for c in 0..nc {
            let p = if y == 0 { base } else { up[c] as i32 };
            row[c] = (p + huff[c].diff(&mut b)?) as u16;
        }
        // The first row always predicts from the left.
        match if y == 0 { 1 } else { pred } {
            1 if nc == 2 => {
                let (mut l0, mut l1) = (row[0] as i32, row[1] as i32);
                for px in row[2..].chunks_exact_mut(2) {
                    l0 += huff[0].diff(&mut b)?;
                    l1 += huff[1].diff(&mut b)?;
                    px[0] = l0 as u16;
                    px[1] = l1 as u16;
                }
            }
            1 => {
                for x in nc..w {
                    row[x] = (row[x - nc] as i32 + huff[x % nc].diff(&mut b)?) as u16;
                }
            }
            p @ 2..=7 => {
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
                    row[x] = (px + huff[x % nc].diff(&mut b)?) as u16;
                }
            }
            _ => return None,
        }
        // Only padding left: the frame was cut short.
        if b.pad > 64 + b.n {
            return None;
        }
    }
    if shift > 0 {
        out.iter_mut().for_each(|v| *v <<= shift);
    }
    Some(out)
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
