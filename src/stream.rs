//! Lets other players open a clip: it is offered on this computer only, over
//! HTTP, as a Matroska file with uncompressed video and sound. The file doesn't
//! exist anywhere. Its layout is worked out in advance, so that a player can
//! ask for any part of it, and frames are developed when they are asked for.

use crate::decode::Frame;
use crate::gpu::{self, Gpu, Pending};
use crate::player::{Clip, Decoder};
use crate::settings::{Fixes, Look};
use std::collections::VecDeque;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ Matroska

fn size8(n: u64) -> [u8; 8] {
    (n | 1 << 56).to_be_bytes()
}

fn element(id: u32, body: &[u8]) -> Vec<u8> {
    let id = id.to_be_bytes();
    let mut o = id[id.iter().take_while(|&&b| b == 0).count()..].to_vec();
    o.extend(size8(body.len() as u64));
    o.extend(body);
    o
}

fn uint(id: u32, v: u64) -> Vec<u8> {
    element(id, &v.to_be_bytes())
}

fn float(id: u32, v: f64) -> Vec<u8> {
    element(id, &v.to_be_bytes())
}

/// Bytes in front of the cluster's first block: id, size and timestamp.
const CLUSTER_HEAD: u64 = 12 + 10;
/// Bytes of a block in front of its data: id, size, track, time and flags.
const BLOCK_HEAD: u64 = 9 + 4;

struct Layout {
    head: Vec<u8>,
    /// Where each cluster starts, and the end of the file.
    starts: Vec<u64>,
    /// Milliseconds.
    times: Vec<u64>,
    /// Sound that belongs to each frame, in bytes.
    sound: Vec<Range<usize>>,
    picture: u64,
}

/// One cluster per recorded frame.
fn layout(clip: &Clip, (w, h): (u32, u32), pcm_bytes: usize) -> Layout {
    let m = &clip.mlv;
    let n = m.frames.len();
    let picture = w as u64 * h as u64 * 3 / 2;
    let ms = |slot: u32| (slot as f64 * 1000.0 / m.fps).round() as u64;
    let times: Vec<u64> = m.slots.iter().map(|&s| ms(s)).collect();
    let audio = m.audio.filter(|_| pcm_bytes > 0);
    let sound: Vec<Range<usize>> = (0..n)
        .map(|i| {
            let Some(a) = audio else { return 0..0 };
            let block = a.channels as usize * 2;
            let at = |slot: u32| ((slot as f64 / m.fps * a.rate as f64) as usize * block).min(pcm_bytes);
            at(m.slots[i])..at(m.slots.get(i + 1).copied().unwrap_or(m.duration_slots()))
        })
        .collect();

    let info = [
        uint(0x2AD7B1, 1_000_000),
        float(0x4489, ms(m.duration_slots()) as f64),
        element(0x4D80, b"MLV Player"),
        element(0x5741, b"MLV Player"),
    ]
    .concat();
    let (dw, dh) = clip.display_size();
    // BT.709, limited range, chroma beside the left luma column.
    let colour = [
        uint(0x55B1, 1),
        uint(0x55B7, 1),
        uint(0x55B8, 2),
        uint(0x55B9, 1),
        uint(0x55BA, 1),
        uint(0x55BB, 1),
    ]
    .concat();
    let video = [
        uint(0xB0, w as u64),
        uint(0xBA, h as u64),
        uint(0x54B0, dw.round() as u64),
        uint(0x54BA, dh.round() as u64),
        element(0x2EB524, b"I420"),
        element(0x55B0, &colour),
    ]
    .concat();
    let mut tracks = element(
        0xAE,
        &[
            uint(0xD7, 1),
            uint(0x73C5, 1),
            uint(0x83, 1),
            uint(0x9C, 0),
            element(0x86, b"V_UNCOMPRESSED"),
            uint(0x23E383, (1e9 / m.fps).round() as u64),
            element(0xE0, &video),
        ]
        .concat(),
    );
    if let Some(a) = audio {
        let format = [float(0xB5, a.rate as f64), uint(0x9F, a.channels as u64), uint(0x6264, 16)].concat();
        tracks.extend(element(
            0xAE,
            &[
                uint(0xD7, 2),
                uint(0x73C5, 2),
                uint(0x83, 2),
                uint(0x9C, 0),
                element(0x86, b"A_PCM/INT/LIT"),
                element(0xE1, &format),
            ]
            .concat(),
        ));
    }

    // Numbers all take eight bytes, so the index has the same size whatever it
    // holds and can be measured before the positions are known.
    let cues = |starts: &[u64]| {
        let points: Vec<u8> = (0..n)
            .flat_map(|i| {
                let place = [uint(0xF7, 1), uint(0xF1, starts.get(i).copied().unwrap_or(0))].concat();
                element(0xBB, &[uint(0xB3, times[i]), element(0xB7, &place)].concat())
            })
            .collect();
        element(0x1C53BB6B, &points)
    };
    let front = [element(0x1549A966, &info), element(0x1654AE6B, &tracks)].concat();
    let mut at = front.len() as u64 + cues(&[]).len() as u64;
    let mut starts = Vec::with_capacity(n + 1);
    for s in &sound {
        starts.push(at);
        at += CLUSTER_HEAD + BLOCK_HEAD + picture;
        at += if s.is_empty() { 0 } else { BLOCK_HEAD + s.len() as u64 };
    }
    starts.push(at);

    let mut head = element(
        0x1A45DFA3,
        &[
            uint(0x4286, 1),
            uint(0x42F7, 1),
            uint(0x42F2, 4),
            uint(0x42F3, 8),
            element(0x4282, b"matroska"),
            uint(0x4287, 4),
            uint(0x4285, 2),
        ]
        .concat(),
    );
    head.extend(0x18538067u32.to_be_bytes());
    head.extend(size8(at));
    let segment = head.len() as u64;
    head.extend(front);
    head.extend(cues(&starts));
    starts.iter_mut().for_each(|s| *s += segment);
    Layout { head, starts, times, sound, picture }
}

impl Layout {
    fn len(&self) -> u64 {
        *self.starts.last().unwrap()
    }

    /// The cluster up to its picture data.
    fn cluster(&self, i: usize, pcm: &[u8]) -> Vec<u8> {
        let mut o = 0x1F43B675u32.to_be_bytes().to_vec();
        o.extend(size8(self.starts[i + 1] - self.starts[i] - 12));
        o.extend([0xE7, 0x88]);
        o.extend(self.times[i].to_be_bytes());
        let mut block = |track: u8, len: u64, data: &[u8]| {
            o.push(0xA3);
            o.extend(size8(len + 4));
            o.extend([0x80 | track, 0, 0, 0x80]);
            o.extend(data);
        };
        let s = &pcm[self.sound[i].clone()];
        if !s.is_empty() {
            block(2, s.len() as u64, s);
        }
        block(1, self.picture, &[]);
        o
    }
}

// ------------------------------------------------------------------ pictures

/// Pictures in the works at the same time.
const AHEAD: usize = 3;

struct Developer {
    gpu: Gpu,
    decoder: Decoder,
    ready: Arc<(Mutex<u64>, Condvar)>,
    /// Started ahead of the reader, so that the graphics card is busy while
    /// finished pictures are being sent.
    started: VecDeque<(usize, Pending)>,
    /// The latest few, because players read in pieces and sometimes twice.
    recent: VecDeque<(usize, Arc<Vec<u8>>)>,
}

/// A clip as a file that can be read from any position.
pub struct Virtual {
    clip: Arc<Clip>,
    look: Look,
    size: (u32, u32),
    layout: Layout,
    pcm: Vec<u8>,
    /// Takes a lot of memory, so only there while somebody is reading.
    developer: Mutex<Option<Developer>>,
}

impl Virtual {
    pub fn new(clip: Clip) -> Virtual {
        let even = |v: u32| (v & !1).max(2);
        let size = (even(clip.mlv.width), even(clip.mlv.height));
        let pcm: Vec<u8> = clip.mlv.read_audio().unwrap_or_default().iter().flat_map(|v| v.to_le_bytes()).collect();
        let layout = layout(&clip, size, pcm.len());
        Virtual { look: clip.default_look(), clip: Arc::new(clip), size, layout, pcm, developer: Mutex::new(None) }
    }

    pub fn len(&self) -> u64 {
        self.layout.len()
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn fps(&self) -> f64 {
        self.clip.mlv.fps
    }

    /// Where frames `from..to` are.
    pub fn frame_bytes(&self, from: usize, to: usize) -> Range<u64> {
        self.layout.starts[from]..self.layout.starts[to]
    }

    pub fn release(&self) {
        *self.developer.lock().unwrap() = None;
    }

    fn picture(&self, index: usize) -> Result<Arc<Vec<u8>>, String> {
        let mut slot = self.developer.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            let (_, device, queue) = gpu::headless()?;
            let mut gpu = Gpu::new(&device, &queue, eframe::wgpu::TextureFormat::Rgba8Unorm);
            gpu.set_clip(&self.clip)?;
            let ready = Arc::new((Mutex::new(0), Condvar::new()));
            let r = ready.clone();
            let decoder = Decoder::new(self.clip.clone(), move || {
                *r.0.lock().unwrap() += 1;
                r.1.notify_all();
            });
            *slot = Some(Developer { gpu, decoder, ready, started: VecDeque::new(), recent: VecDeque::new() });
        }
        let d = slot.as_mut().unwrap();
        if let Some((_, p)) = d.recent.iter().find(|(i, _)| *i == index) {
            return Ok(p.clone());
        }
        d.decoder.request(index, true, false);
        // After a jump, what was started for the old position is of no use.
        while d.started.front().is_some_and(|(i, _)| *i != index) {
            let (_, p) = d.started.pop_front().unwrap();
            d.gpu.finish_i420(p)?;
        }
        if d.started.is_empty() {
            let frame = loop {
                let seen = *d.ready.0.lock().unwrap();
                if let Some(f) = d.decoder.get(index) {
                    break f;
                }
                let count = d.ready.0.lock().unwrap();
                drop(d.ready.1.wait_while(count, |c| *c == seen).unwrap());
            };
            match frame {
                Ok(f) => self.start(d, &f),
                Err(e) => log::warn!("{e}"),
            }
        }
        let mut next = d.started.back().map_or(index, |(i, _)| *i) + 1;
        while d.started.len() < AHEAD && next < self.clip.mlv.frames.len() {
            let Some(Ok(f)) = d.decoder.get(next) else { break };
            self.start(d, &f);
            next += 1;
        }
        let picture = match d.started.front() {
            Some((i, _)) if *i == index => {
                let (_, p) = d.started.pop_front().unwrap();
                Arc::new(d.gpu.finish_i420(p)?)
            }
            // Hold the picture over a damaged frame.
            _ => d.recent.back().map(|(_, p)| p.clone()).unwrap_or_else(|| {
                let (w, h) = self.size;
                let mut black = vec![16; self.layout.picture as usize];
                black[w as usize * h as usize..].fill(128);
                Arc::new(black)
            }),
        };
        d.recent.push_back((index, picture.clone()));
        if d.recent.len() > 4 {
            d.recent.pop_front();
        }
        Ok(picture)
    }

    fn start(&self, d: &mut Developer, f: &Frame) {
        d.gpu.upload(f);
        d.gpu.develop(&self.clip, f, &Fixes::default());
        let p = d.gpu.start_i420(&self.clip, &self.look, self.size.0, self.size.1);
        d.started.push_back((f.index, p));
    }

    /// Writes part of the file.
    pub fn copy(&self, range: Range<u64>, out: &mut impl Write) -> io::Result<()> {
        let mut at = range.start;
        // Writes what the range wants of a piece that starts at `start`.
        let mut piece = |at: &mut u64, start: u64, data: &[u8]| {
            let end = (start + data.len() as u64).min(range.end);
            if *at < end {
                out.write_all(&data[(*at - start) as usize..(end - start) as usize])?;
                *at = end;
            }
            io::Result::Ok(())
        };
        piece(&mut at, 0, &self.layout.head)?;
        while at < range.end {
            let i = self.layout.starts.partition_point(|&s| s <= at) - 1;
            let start = self.layout.starts[i];
            let front = self.layout.cluster(i, &self.pcm);
            piece(&mut at, start, &front)?;
            if at < range.end {
                let picture = self.picture(i).map_err(io::Error::other)?;
                piece(&mut at, start + front.len() as u64, &picture)?;
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------- HTTP

/// Without readers for this long, memory is given back.
const RELEASE: Duration = Duration::from_secs(20);
/// And after this long the program ends. A stopped clip can be started again
/// from a player's list until then.
const QUIT: Duration = Duration::from_secs(30 * 60);

fn percent(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn unpercent(s: &str) -> String {
    let (b, mut o, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match (b[i], b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(x), Some(y)) => {
                o.push((x * 16 + y) as u8);
                i += 3;
            }
            (c, ..) => {
                o.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&o).into_owned()
}

/// A request this server can answer. `None` in place of the range is everything.
fn parse(r: &mut impl BufRead) -> Option<(String, String, Option<(u64, Option<u64>)>)> {
    let mut limited = r.take(16 << 10);
    let mut line = String::new();
    limited.read_line(&mut line).ok()?;
    let mut words = line.split_whitespace();
    let (method, path) = (words.next()?.to_string(), words.next()?.to_string());
    let mut range = None;
    loop {
        let mut line = String::new();
        if limited.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim();
        if line.is_empty() {
            return Some((method, path, range));
        }
        if let Some((_, v)) = line.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("range")) {
            let (a, b) = v.trim().strip_prefix("bytes=").and_then(|v| v.split_once('-'))?;
            range = Some((a.parse().ok()?, b.parse().ok()));
        }
    }
}

fn answer(file: &Virtual, secret: &str, stream: TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let request = parse(&mut BufReader::new(&stream));
    let mut out = &stream;
    let mut refuse = |status: &str| write!(out, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let Some((method, path, range)) = request else { return refuse("400 Bad Request") };
    // Web pages can reach this port too, but can't guess the secret.
    if path.split('/').nth(1) != Some(secret) {
        return refuse("404 Not Found");
    }
    if method != "GET" && method != "HEAD" {
        return refuse("405 Method Not Allowed");
    }
    let len = file.len();
    let (from, to) = range.map_or((0, len), |(a, b)| (a, b.map_or(len, |b| b.saturating_add(1).min(len))));
    if from >= to {
        return refuse("416 Range Not Satisfiable");
    }
    let status = if range.is_some() {
        format!("206 Partial Content\r\nContent-Range: bytes {from}-{}/{len}", to - 1)
    } else {
        "200 OK".into()
    };
    write!(
        out,
        "HTTP/1.1 {status}\r\nContent-Type: video/x-matroska\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
        to - from
    )?;
    if method == "GET" { file.copy(from..to, &mut out) } else { Ok(()) }
}

pub struct Server {
    listener: TcpListener,
    secret: String,
    file: Virtual,
    name: String,
}

impl Server {
    pub fn open(path: &Path) -> Result<Server, String> {
        let clip = Clip::open(path)?;
        let name = path.file_stem().map_or("clip".into(), |n| n.to_string_lossy().into_owned());
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
        // Seeded by the operating system.
        let secret = format!("{:016x}{:016x}", RandomState::new().hash_one(1), RandomState::new().hash_one(2));
        let file = Virtual::new(clip);
        // Better to hear now that there is no usable graphics card. The player
        // asks for this picture next anyway.
        file.picture(0)?;
        Ok(Server { listener, secret, file, name })
    }

    pub fn url(&self) -> String {
        let port = self.listener.local_addr().map_or(0, |a| a.port());
        format!("http://127.0.0.1:{port}/{}/{}.mkv", self.secret, percent(&self.name))
    }

    /// Returns when nobody has read for a while.
    pub fn run(self) {
        let s = Arc::new(self);
        let busy = Arc::new((AtomicUsize::new(0), Mutex::new(Instant::now())));
        let (accept, count) = (s.clone(), busy.clone());
        std::thread::spawn(move || {
            for stream in accept.listener.incoming().flatten() {
                count.0.fetch_add(1, Ordering::SeqCst);
                let (s, count) = (accept.clone(), count.clone());
                std::thread::spawn(move || {
                    // Players hang up whenever they like.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| answer(&s.file, &s.secret, stream)));
                    *count.1.lock().unwrap() = Instant::now();
                    count.0.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        let mut released = false;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let idle = busy.1.lock().unwrap().elapsed();
            if busy.0.load(Ordering::SeqCst) > 0 {
                released = false;
            } else if idle > QUIT {
                return;
            } else if idle > RELEASE && !released {
                s.file.release();
                released = true;
            }
        }
    }
}
