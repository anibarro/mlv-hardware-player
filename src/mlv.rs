//! MLV v2.0 container parser.
//!
//! Only block headers are read when opening, so multi-gigabyte recordings open
//! quickly. Recordings split into .MLV/.M00/.M01... are opened as one clip.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

const CLASS_RAW: u16 = 0x01;
const FLAG_LZMA: u16 = 0x80;
const FLAG_DELTA: u16 = 0x40;
const FLAG_LJ92: u16 = 0x20;
const FLAG_JPEG2K: u16 = 0x10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    None,
    Lj92,
}

#[derive(Clone, Copy, Debug)]
pub struct FrameRef {
    pub chunk: usize,
    pub offset: u64,
    pub size: u32,
    pub number: u32,
    /// Microseconds since the recording started.
    pub time: u64,
    pub pan: (u16, u16),
}

#[derive(Clone, Copy, Debug)]
pub struct AudioFormat {
    pub channels: u16,
    pub rate: u32,
    pub bits: u16,
}

/// How sensor pixels were combined: (binning + skipping) per axis.
#[derive(Clone, Copy, Debug)]
pub struct Sampling {
    pub x: u8,
    pub y: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct WhiteBalance {
    pub mode: u32,
    pub kelvin: u32,
    pub gains: [u32; 3],
}

#[derive(Clone, Copy, Debug)]
pub struct DarkRef {
    pub frame: FrameRef,
    pub bits: u32,
    pub black: i32,
}

#[derive(Clone, Debug, Default)]
pub struct Metadata {
    pub camera_name: String,
    pub camera_model: u32,
    pub lens: String,
    pub iso: u32,
    pub shutter_us: u64,
    pub aperture: u16,
    pub focal_length: u16,
    pub date: String,
    pub info: String,
    /// `(mode, iso)` from the DISO block; mode 0 means dual ISO was off.
    pub dual_iso: Option<(u32, i32)>,
}

pub struct Mlv {
    pub path: PathBuf,
    files: Vec<Box<dyn Source>>,
    pub frames: Vec<FrameRef>,
    /// When each frame is shown, in frame periods. Gaps are dropped frames.
    pub slots: Vec<u32>,
    pub audio_blocks: Vec<FrameRef>,
    pub width: u32,
    pub height: u32,
    /// Size of the whole raw buffer the frame was cropped from.
    pub raw_width: u32,
    pub raw_height: u32,
    pub bits: u32,
    pub black: i32,
    /// Where the sensor clips. Starts as `file_white`, and is lowered when the
    /// frames show that they clip earlier.
    pub white: i32,
    pub file_white: i32,
    pub compression: Compression,
    pub fps: f64,
    pub audio: Option<AudioFormat>,
    pub sampling: Option<Sampling>,
    pub wb: Option<WhiteBalance>,
    pub meta: Metadata,
    /// Averaged dark frame embedded in the recording.
    pub dark: Option<DarkRef>,
    /// Table that turns stored values into linear ones, when present.
    pub curve: Option<Vec<u16>>,
    pub warnings: Vec<String>,
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2).map_or(0, |s| u16::from_le_bytes(s.try_into().unwrap()))
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap()))
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    b.get(o..o + 8).map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap()))
}
fn str_at(b: &[u8], o: usize, len: usize) -> String {
    let s = b.get(o..(o + len).min(b.len())).unwrap_or(&[]);
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf8_lossy(&s[..end]).trim().to_string()
}

/// Where a recording is read from. Decoder threads read at the same time.
pub trait Source: Send + Sync {
    fn size(&self) -> io::Result<u64>;
    /// Fills the buffer unless the data ends first. Returns the bytes read.
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;
}

impl Source for File {
    fn size(&self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }

    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        read_file_at(self, buf, offset)
    }
}

/// Positional read that never touches a shared cursor.
fn read_file_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        #[cfg(unix)]
        let r = std::os::unix::fs::FileExt::read_at(file, &mut buf[done..], offset + done as u64);
        #[cfg(windows)]
        let r = std::os::windows::fs::FileExt::seek_read(file, &mut buf[done..], offset + done as u64);
        match r {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            // Windows reports a read starting past the end as an error.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        }
    }
    Ok(done)
}

/// Replaces the last two characters of the extension: X.MLV -> X.M00.
fn chunk_path(first: &Path, n: usize) -> PathBuf {
    let ext = first.extension().and_then(|e| e.to_str()).unwrap_or("MLV");
    let lead = &ext[..ext.chars().next().map_or(0, char::len_utf8)];
    first.with_extension(format!("{lead}{n:02}"))
}

/// Opening any part of a split recording opens the recording.
fn first_chunk(path: &Path) -> PathBuf {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let is_part = ext.len() == 3
        && ext.is_ascii()
        && ext[..1].eq_ignore_ascii_case("m")
        && ext[1..].bytes().all(|b| b.is_ascii_digit());
    if is_part {
        for e in ["MLV", "mlv", "Mlv"] {
            let p = path.with_extension(e);
            if p.is_file() {
                return p;
            }
        }
    }
    path.to_path_buf()
}

const KNOWN: [&[u8; 4]; 24] = [
    b"MLVI", b"VIDF", b"AUDF", b"RAWI", b"RAWC", b"WAVI", b"EXPO", b"LENS", b"ELNS", b"WBAL", b"STYL", b"RTCI",
    b"IDNT", b"INFO", b"DISO", b"MARK", b"ELVL", b"DEBG", b"VERS", b"DARK", b"CURV", b"NULL", b"BKUP", b"XREF",
];

/// Finds the next plausible block after damaged data.
fn resync(file: &dyn Source, from: u64, len: u64) -> io::Result<Option<u64>> {
    let mut buf = vec![0u8; 4 << 20];
    let mut pos = from;
    while pos + 16 <= len {
        let n = file.read_at(&mut buf, pos)?;
        if n < 16 {
            return Ok(None);
        }
        for i in 0..=n - 16 {
            let t = &buf[i..i + 4];
            if t == b"VIDF" || t == b"AUDF" || t == b"NULL" || t == b"RTCI" {
                let size = u32_at(&buf, i + 4) as u64;
                if size >= 16 && pos + i as u64 + size <= len {
                    return Ok(Some(pos + i as u64));
                }
            }
        }
        pos += (n - 15) as u64;
    }
    Ok(None)
}

impl Mlv {
    pub fn open(path: &Path) -> Result<Mlv, String> {
        let path = first_chunk(path);
        let first = File::open(&path).map_err(|e| format!("Can't open {}: {e}", path.display()))?;
        let mut files: Vec<Box<dyn Source>> = vec![Box::new(first)];
        for n in 0..100 {
            match File::open(chunk_path(&path, n)) {
                Ok(f) => files.push(Box::new(f)),
                Err(_) => break,
            }
        }
        Mlv::from_sources(path, files)
    }

    /// Opens a recording that isn't necessarily a file. `path` is only a name.
    pub fn from_sources(path: PathBuf, files: Vec<Box<dyn Source>>) -> Result<Mlv, String> {
        let mut m = Mlv {
            path,
            files,
            frames: vec![],
            slots: vec![],
            audio_blocks: vec![],
            width: 0,
            height: 0,
            raw_width: 0,
            raw_height: 0,
            bits: 0,
            black: 0,
            white: 0,
            file_white: 0,
            compression: Compression::None,
            fps: 0.0,
            audio: None,
            sampling: None,
            wb: None,
            meta: Metadata::default(),
            dark: None,
            curve: None,
            warnings: vec![],
        };
        let mut class = None;
        for chunk in 0..m.files.len() {
            m.scan(chunk, &mut class).map_err(|e| format!("{}: {e}", m.path.display()))?;
        }
        m.finish(class.unwrap_or(0))?;
        Ok(m)
    }

    fn scan(&mut self, chunk: usize, class: &mut Option<u16>) -> Result<(), String> {
        let len = self.files[chunk].size().map_err(|e| e.to_string())?;
        let mut pos = 0u64;
        // Covers every fixed-size header we use, including the 192-byte RAWI.
        let mut b = [0u8; 256];
        while pos + 16 <= len {
            let n = self.files[chunk].read_at(&mut b, pos).map_err(|e| e.to_string())?;
            let tag: [u8; 4] = b[..4].try_into().unwrap();
            let size = u32_at(&b, 4) as u64;
            if pos == 0 && &tag != b"MLVI" {
                if chunk == 0 {
                    return Err("this is not a Magic Lantern MLV file".into());
                }
                self.warnings.push(format!("Part {chunk} of the recording has no MLV header and was skipped"));
                return Ok(());
            }
            if !KNOWN.contains(&&tag) || size < 16 {
                self.warnings.push(format!("Damaged data at byte {pos}"));
                match resync(&*self.files[chunk], pos + 1, len).map_err(|e| e.to_string())? {
                    Some(p) => {
                        pos = p;
                        continue;
                    }
                    None => return Ok(()),
                }
            }
            if pos + size > len && matches!(&tag, b"VIDF" | b"AUDF") {
                self.warnings.push("The recording ends in the middle of a frame".into());
                return Ok(());
            }
            let h = &b[..n.min(size as usize)];
            let time = u64_at(h, 8);
            match &tag {
                b"MLVI" if class.is_none() => {
                    *class = Some(u16_at(h, 32));
                    let den = u32_at(h, 48);
                    if den != 0 {
                        self.fps = u32_at(h, 44) as f64 / den as f64;
                    }
                }
                b"VIDF" => {
                    let space = u32_at(h, 28) as u64;
                    if 32 + space < size {
                        self.frames.push(FrameRef {
                            chunk,
                            offset: pos + 32 + space,
                            size: (size - 32 - space) as u32,
                            number: u32_at(h, 16),
                            time,
                            pan: (u16_at(h, 24), u16_at(h, 26)),
                        });
                    }
                }
                b"AUDF" => {
                    let space = u32_at(h, 20) as u64;
                    if 24 + space < size {
                        self.audio_blocks.push(FrameRef {
                            chunk,
                            offset: pos + 24 + space,
                            size: (size - 24 - space) as u32,
                            number: u32_at(h, 16),
                            time,
                            pan: (0, 0),
                        });
                    }
                }
                b"RAWI" if self.width == 0 => {
                    self.width = u16_at(h, 16) as u32;
                    self.height = u16_at(h, 18) as u32;
                    self.raw_height = u32_at(h, 28);
                    self.raw_width = u32_at(h, 32);
                    self.bits = u32_at(h, 44);
                    self.black = u32_at(h, 48) as i32;
                    self.white = u32_at(h, 52) as i32;
                }
                b"RAWC" if h.len() >= 28 => {
                    self.sampling = Some(Sampling { x: h[24] + h[25], y: h[26] + h[27] });
                }
                b"WAVI" => {
                    self.audio =
                        Some(AudioFormat { channels: u16_at(h, 18), rate: u32_at(h, 20), bits: u16_at(h, 30) });
                }
                b"EXPO" if self.meta.iso == 0 => {
                    self.meta.iso = u32_at(h, 20);
                    self.meta.shutter_us = u64_at(h, 32);
                }
                b"LENS" if self.meta.aperture == 0 && self.meta.focal_length == 0 => {
                    self.meta.focal_length = u16_at(h, 16);
                    self.meta.aperture = u16_at(h, 20);
                    if self.meta.lens.is_empty() {
                        self.meta.lens = str_at(h, 32, 32);
                    }
                }
                b"ELNS" if h.len() > 31 => {
                    let name = str_at(h, 31, h.len());
                    if !name.is_empty() {
                        self.meta.lens = name;
                    }
                }
                b"WBAL" if self.wb.is_none() => {
                    self.wb = Some(WhiteBalance {
                        mode: u32_at(h, 16),
                        kelvin: u32_at(h, 20),
                        gains: [u32_at(h, 24), u32_at(h, 28), u32_at(h, 32)],
                    });
                }
                b"RTCI" if self.meta.date.is_empty() => {
                    self.meta.date = format!(
                        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                        1900 + u16_at(h, 26) as u32,
                        u16_at(h, 24) + 1,
                        u16_at(h, 22),
                        u16_at(h, 20),
                        u16_at(h, 18),
                        u16_at(h, 16)
                    );
                }
                b"IDNT" if self.meta.camera_model == 0 => {
                    self.meta.camera_name = str_at(h, 16, 32);
                    self.meta.camera_model = u32_at(h, 48);
                }
                b"INFO" if self.meta.info.is_empty() => self.meta.info = str_at(h, 16, h.len()),
                b"DISO" => self.meta.dual_iso = Some((u32_at(h, 16), u32_at(h, 20) as i32)),
                b"DARK" if self.dark.is_none() => {
                    // The averaged frame follows an 84-byte header.
                    let f = FrameRef {
                        chunk,
                        offset: pos + 84,
                        size: size.saturating_sub(84) as u32,
                        number: 0,
                        time: 0,
                        pan: (0, 0),
                    };
                    self.dark = Some(DarkRef { frame: f, bits: u32_at(h, 36), black: u32_at(h, 40) as i32 });
                }
                b"CURV" if self.curve.is_none() && size > 16 => {
                    let mut raw = vec![0u8; (size - 16).min(131_072) as usize];
                    self.files[chunk].read_at(&mut raw, pos + 16).map_err(|e| e.to_string())?;
                    let mut lut: Vec<u16> =
                        raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                    lut.resize(65536, 0);
                    self.curve = Some(lut);
                }
                _ => {}
            }
            pos += size;
        }
        Ok(())
    }

    fn finish(&mut self, class: u16) -> Result<(), String> {
        if self.frames.is_empty() {
            return Err("this file contains no video frames".into());
        }
        if class & 0x0f != CLASS_RAW {
            return Err("this MLV holds processed video, not raw frames".into());
        }
        if class & (FLAG_LZMA | FLAG_DELTA | FLAG_JPEG2K) != 0 {
            return Err(format!("this MLV uses a compression that isn't supported yet (class {class:#x})"));
        }
        if class & FLAG_LJ92 != 0 {
            self.compression = Compression::Lj92;
        }
        if self.width == 0 || self.height == 0 || self.width > 16384 || self.height > 16384 {
            return Err(format!("invalid frame size {}x{}", self.width, self.height));
        }
        if !matches!(self.bits, 10 | 12 | 14 | 16) {
            return Err(format!("{}-bit raw isn't supported", self.bits));
        }
        if self.compression == Compression::None {
            let need = self.packed_size();
            let before = self.frames.len();
            self.frames.retain(|f| f.size as usize >= need);
            if self.frames.is_empty() {
                return Err("every frame is smaller than its header says".into());
            }
            if self.frames.len() != before {
                self.warnings.push(format!("{} incomplete frames were skipped", before - self.frames.len()));
            }
        }
        if self.black <= 0 || self.white <= self.black {
            self.warnings.push("Black or white level missing, using typical Canon values".into());
            self.black = 2048 >> (14 - self.bits.min(14));
            self.white = 15000 >> (14 - self.bits.min(14));
        }
        self.file_white = self.white;
        if !(1.0..=1000.0).contains(&self.fps) {
            self.warnings.push("Frame rate missing, playing at 23.976 fps".into());
            self.fps = 24000.0 / 1001.0;
        }
        // Buffers are written to card out of order.
        self.frames.sort_by_key(|f| (f.time, f.number));
        self.audio_blocks.sort_by_key(|f| (f.time, f.number));
        self.audio = self.audio.filter(|a| {
            matches!(a.channels, 1..=8) && (4000..=384_000).contains(&a.rate) && a.bits == 16
                && !self.audio_blocks.is_empty()
        });
        self.slots = slots(&self.frames);
        Ok(())
    }

    /// Multiplier that brings stored values to a common 14-bit scale.
    pub fn scale14(&self) -> f32 {
        if self.curve.is_some() || self.compression == Compression::Lj92 {
            // Lossless modes usually keep the 14-bit black level (1024 or 2048)
            // and just use fewer levels above it. Some scale everything down,
            // black included.
            match self.file_white {
                16384.. => 0.25,
                1..4096 if self.black < 700 => 2f32.powi(13 - self.file_white.ilog2() as i32),
                _ => 1.0,
            }
        } else {
            2f32.powi(14 - self.bits as i32)
        }
    }

    pub fn packed_size(&self) -> usize {
        (self.width as usize * self.height as usize * self.bits as usize).div_ceil(8)
    }

    pub fn read(&self, f: &FrameRef) -> Result<Vec<u8>, String> {
        let mut buf = vec![0u8; f.size as usize];
        let n = self.files[f.chunk].read_at(&mut buf, f.offset).map_err(|e| e.to_string())?;
        if n < buf.len() { Err("unexpected end of file".into()) } else { Ok(buf) }
    }

    /// All audio as interleaved samples, trimmed or padded so that sample 0
    /// belongs to the first video frame.
    pub fn read_audio(&self) -> Option<Vec<i16>> {
        let a = self.audio?;
        let mut bytes = Vec::with_capacity(self.audio_blocks.iter().map(|b| b.size as usize).sum());
        for b in &self.audio_blocks {
            bytes.extend(self.read(b).ok()?);
        }
        let mut pcm: Vec<i16> = bytes.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        let lead_us = self.frames[0].time as f64 - self.audio_blocks[0].time as f64;
        let ch = a.channels as usize;
        let n = (lead_us.abs().min(60e6) * a.rate as f64 / 1e6) as usize * ch;
        if lead_us >= 0.0 {
            pcm.drain(..n.min(pcm.len()));
        } else {
            pcm.splice(0..0, std::iter::repeat_n(0, n));
        }
        Some(pcm)
    }

    /// Horizontal stretch that undoes line skipping or pixel binning.
    pub fn pixel_aspect(&self) -> f32 {
        match self.sampling {
            Some(Sampling { x, y }) if x > 0 && y > 0 => x as f32 / y as f32,
            _ => 1.0,
        }
    }

    /// Length in frame periods.
    pub fn duration_slots(&self) -> u32 {
        self.slots.last().map_or(0, |s| s + 1)
    }

    /// Last frame that starts at or before the slot.
    pub fn frame_at_slot(&self, slot: u32) -> usize {
        self.slots.partition_point(|&s| s <= slot).saturating_sub(1)
    }
}

/// Frame numbers keep dropped frames as gaps so sound stays in sync, unless
/// they are nonsense, in which case the frames simply play back to back.
fn slots(frames: &[FrameRef]) -> Vec<u32> {
    let first = frames[0].number;
    let last = frames[frames.len() - 1].number;
    let increasing = frames.windows(2).all(|w| w[1].number > w[0].number);
    if increasing && ((last - first) as usize) < frames.len() * 2 + 100 {
        frames.iter().map(|f| f.number - first).collect()
    } else {
        (0..frames.len() as u32).collect()
    }
}
