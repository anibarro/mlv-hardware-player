//! Turns stored frames into data the GPU can take.

use crate::lj92;
use crate::mlv::{Compression, Mlv};

pub enum Samples {
    /// Still bit-packed as recorded; the GPU unpacks it.
    Packed(Vec<u8>),
    Unpacked(Vec<u16>),
}

pub struct Frame {
    pub index: usize,
    pub samples: Samples,
    /// Bits per sample as stored in `samples`.
    pub bits: u32,
    pub pan: (u16, u16),
    /// First of the two dark rows in each group of four, for dual ISO clips.
    pub dark_row: Option<u32>,
    /// Recorded with one exposure, although the clip is dual ISO.
    pub single_iso: bool,
}

impl Frame {
    pub fn bytes(&self) -> &[u8] {
        match &self.samples {
            Samples::Packed(b) => b,
            Samples::Unpacked(v) => bytemuck::cast_slice(v),
        }
    }

    /// One sample, whatever the storage. Slow; for sparse statistics.
    pub fn sample(&self, i: usize) -> u16 {
        match &self.samples {
            Samples::Packed(b) => packed_sample(b, self.bits, i),
            Samples::Unpacked(v) => v[i],
        }
    }

    pub fn to_u16(&self, count: usize) -> Vec<u16> {
        match &self.samples {
            Samples::Packed(b) => unpack(b, self.bits, count),
            Samples::Unpacked(v) => v.clone(),
        }
    }
}

/// Samples are packed most significant bit first into little-endian 16-bit words.
fn packed_sample(b: &[u8], bits: u32, i: usize) -> u16 {
    let bit = i * bits as usize;
    let word = |w: usize| b.get(w * 2..w * 2 + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]) as u32);
    let pair = word(bit / 16) << 16 | word(bit / 16 + 1);
    (pair >> (32 - bit as u32 % 16 - bits) & ((1 << bits) - 1)) as u16
}

pub fn unpack(b: &[u8], bits: u32, count: usize) -> Vec<u16> {
    let mut out = Vec::with_capacity(count + 16);
    let mask = (1u64 << bits) - 1;
    let (mut acc, mut n) = (0u64, 0);
    let mut words = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
    while out.len() < count {
        while n < bits {
            acc = acc << 16 | words.next().unwrap_or(0) as u64;
            n += 16;
        }
        n -= bits;
        out.push((acc >> n & mask) as u16);
    }
    out
}

/// Inverse of [`unpack`], for test clips.
pub fn pack(px: &[u16], bits: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(px.len() * bits as usize / 8 + 2);
    let (mut acc, mut n) = (0u64, 0);
    for &p in px {
        acc = acc << bits | p as u64;
        n += bits;
        while n >= 16 {
            n -= 16;
            out.extend(((acc >> n) as u16).to_le_bytes());
        }
    }
    if n > 0 {
        out.extend(((acc << (16 - n)) as u16).to_le_bytes());
    }
    out
}

pub fn decode_frame(m: &Mlv, index: usize) -> Result<Frame, String> {
    let f = &m.frames[index];
    let mut data = m.read(f)?;
    let count = (m.width * m.height) as usize;
    let (mut samples, mut bits) = match m.compression {
        Compression::None => {
            data.truncate(m.packed_size());
            (Samples::Packed(data), m.bits)
        }
        Compression::Lj92 => {
            let px = lj92::decode(&data)?;
            if px.len() != count {
                return Err(format!("frame {index} holds {} pixels instead of {count}", px.len()));
            }
            (Samples::Unpacked(px), 16)
        }
    };
    if let Some(curve) = &m.curve {
        let mut px = match samples {
            Samples::Packed(b) => unpack(&b, bits, count),
            Samples::Unpacked(v) => v,
        };
        px.iter_mut().for_each(|v| *v = curve[*v as usize]);
        samples = Samples::Unpacked(px);
        bits = 16;
    }
    Ok(Frame { index, samples, bits, pan: f.pan, dark_row: None, single_iso: false })
}

/// A dark frame ready to subtract: 14-bit scale, relative to its black level.
pub fn dark_frame(m: &Mlv, source: &Mlv) -> Result<Vec<f32>, String> {
    if (m.width, m.height) != (source.width, source.height) {
        return Err(format!(
            "the dark frame is {}x{} but the clip is {}x{}",
            source.width, source.height, m.width, m.height
        ));
    }
    let count = (m.width * m.height) as usize;
    if let Some(d) = &source.dark {
        if !matches!(d.bits, 10 | 12 | 14 | 16) || (d.frame.size as usize) < count * d.bits as usize / 8 {
            return Err("the embedded dark frame is damaged".into());
        }
        let k = 2f32.powi(14 - d.bits as i32);
        let px = unpack(&source.read(&d.frame)?, d.bits, count);
        return Ok(px.iter().map(|&v| (v as f32 - d.black as f32) * k).collect());
    }
    // Any clip shot with the lens cap on works: average up to 64 of its frames.
    let n = source.frames.len().min(64);
    let mut sum = vec![0u32; count];
    for i in 0..n {
        let px = decode_frame(source, i * source.frames.len() / n)?.to_u16(count);
        sum.iter_mut().zip(px).for_each(|(s, v)| *s += v as u32);
    }
    let k = source.scale14();
    Ok(sum.iter().map(|&s| (s as f32 / n as f32 - source.black as f32) * k).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packing_round_trips() {
        for bits in [10, 12, 14, 16] {
            let px: Vec<u16> = (0..997u32).map(|i| (i * 7919 % (1 << bits)) as u16).collect();
            let b = pack(&px, bits);
            assert_eq!(unpack(&b, bits, px.len()), px);
            assert!((0..px.len()).all(|i| packed_sample(&b, bits, i) == px[i]));
        }
    }
}
