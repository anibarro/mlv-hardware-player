//! The wgpu side: raw development in compute passes, then one draw call.
//!
//! wgpu runs on Vulkan (Windows, Linux), Metal (macOS) and DirectX 12.

use crate::color;
use crate::decode::{Frame, Samples};
use crate::focus::Mask;
use crate::lut::Lut;
use crate::player::Clip;
use crate::settings::{Auto, Curve, Demosaic, Fixes, Look};
use bytemuck::{Pod, Zeroable};
use eframe::wgpu;
use wgpu::TextureFormat as Tf;
use std::cell::OnceCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RawParams {
    size: [i32; 2],
    bits: u32,
    flags: u32,
    scale: f32,
    black: f32,
    white: f32,
    demosaic: u32,
    dark_row: i32,
    diso_gain: f32,
    diso_black: f32,
    chroma: i32,
    stripes: [f32; 8],
    gains: [f32; 4],
}

const DARK_FRAME: u32 = 1;
const STRIPES: u32 = 2;
const DUAL_ISO: u32 = 4;
const REPAIR: u32 = 8;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ViewParams {
    uv_origin: [f32; 2],
    uv_size: [f32; 2],
    size: [f32; 2],
    ratio: [f32; 2],
    gains: [f32; 4],
    matrix: [[f32; 4]; 3],
    exposure: f32,
    contrast: f32,
    saturation: f32,
    sharpen: f32,
    curve: u32,
    rebuild: u32,
    lut_size: f32,
    to_linear: u32,
    quick: u32,
    padding: [u32; 3],
}

/// Which part of the frame to draw, and over how many screen pixels.
#[derive(Clone, Copy, Debug)]
pub struct Viewport {
    pub uv_origin: [f32; 2],
    pub uv_size: [f32; 2],
    pub pixels: [f32; 2],
}

impl Viewport {
    pub fn full(w: u32, h: u32) -> Self {
        Viewport { uv_origin: [0.0; 2], uv_size: [1.0; 2], pixels: [w as f32, h as f32] }
    }
}

struct Pipelines {
    unpack: wgpu::ComputePipeline,
    fix_pixels: wgpu::ComputePipeline,
    noise_columns: wgpu::ComputePipeline,
    noise_rows: wgpu::ComputePipeline,
    noise_apply: wgpu::ComputePipeline,
    dual_iso: wgpu::ComputePipeline,
    chroma_smooth: wgpu::ComputePipeline,
    demosaic_simple: wgpu::ComputePipeline,
    rcd_directions: wgpu::ComputePipeline,
    rcd_green: wgpu::ComputePipeline,
    rcd_diagonal: wgpu::ComputePipeline,
    rcd_finish: wgpu::ComputePipeline,
    /// By how dual ISO is treated (not, merged, base ISO only) and whether
    /// nothing else is left to do. Made when first needed.
    half_size: [[OnceCell<wgpu::ComputePipeline>; 2]; 3],
    dual_base: wgpu::ComputePipeline,
}

/// Everything sized for one clip.
struct Images {
    size: (u32, u32),
    raw: [wgpu::TextureView; 2],
    green: wgpu::TextureView,
    directions: wgpu::TextureView,
    half_rgb: wgpu::TextureView,
    rgb: wgpu::TextureView,
    /// For playing on a slow graphics card, and whether it holds the picture.
    small: wgpu::TextureView,
    use_small: bool,
    recorded: wgpu::Buffer,
    shared: Option<Shared>,
    dark: Option<wgpu::Buffer>,
    mask: wgpu::Buffer,
    mask_count: usize,
    mask_bits: Mask,
    /// Positions set in the mask.
    repairs: Vec<u32>,
    /// What the mask was built for: pan position, focus fix, bad pixel fix.
    mask_key: Option<((u16, u16), bool, bool)>,
    offsets: wgpu::Buffer,
}

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipes: Pipelines,
    raw: wgpu::ShaderModule,
    draw: wgpu::RenderPipeline,
    target_is_srgb: bool,
    raw_params: wgpu::Buffer,
    view_params: wgpu::Buffer,
    sampler: wgpu::Sampler,
    lut: wgpu::TextureView,
    lut_size: u32,
    images: Option<Images>,
    draw_group: Option<wgpu::BindGroup>,
}

/// Limits to request from a graphics card with these: defaults, raised where
/// large sensors need it. Small ones such as the Raspberry Pi's stay below the
/// defaults, and asking for more than there is fails.
pub fn limits(a: &wgpu::Limits) -> wgpu::Limits {
    wgpu::Limits {
        max_texture_dimension_2d: a.max_texture_dimension_2d,
        max_storage_buffer_binding_size: a.max_storage_buffer_binding_size,
        max_buffer_size: a.max_buffer_size,
        ..Default::default()
    }
    .or_worse_values_from(a)
}

/// Whether the best demosaicing is too much for this graphics card to begin
/// with. The Raspberry Pi's is called V3D.
pub fn is_slow(info: &wgpu::AdapterInfo) -> bool {
    info.name.starts_with("V3D")
}

/// Optional abilities to request. With this one, recorded frames go straight
/// into memory that the graphics chip reads, see [`Shared`].
pub fn features(adapter: &wgpu::Adapter) -> wgpu::Features {
    if is_slow(&adapter.get_info()) { adapter.features() & wgpu::Features::MAPPABLE_PRIMARY_BUFFERS } else { wgpu::Features::empty() }
}

/// Buffers that the processor fills and the graphics chip reads in place, for
/// chips that share the computer's memory. It saves a copy of every frame. On
/// the Raspberry Pi 5 pictures also came out with their upper part from one
/// frame and the rest from another, as if they were developed before that copy
/// was complete. Taking turns, no frame is written over one still in use.
#[derive(Default)]
struct Shared {
    idle: Vec<(wgpu::Buffer, Arc<AtomicBool>)>,
}

impl Shared {
    fn buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("recorded, shared"),
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::MAP_WRITE,
            mapped_at_creation: true,
        })
    }

    /// One that is ready to be written, the longest unused first.
    fn take(&mut self, device: &wgpu::Device, size: u64) -> wgpu::Buffer {
        if self.idle.len() < 2 {
            return Shared::buffer(device, size);
        }
        if !self.idle[0].1.load(Ordering::Acquire) {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }
        let (buffer, ready) = self.idle.remove(0);
        // Mapping only fails when the device is lost.
        if ready.load(Ordering::Acquire) { buffer } else { Shared::buffer(device, size) }
    }

    /// Becomes ready once the graphics chip has finished with it.
    fn give_back(&mut self, buffer: wgpu::Buffer) {
        let ready = Arc::new(AtomicBool::new(false));
        let done = ready.clone();
        buffer.map_async(wgpu::MapMode::Write, .., move |r| done.store(r.is_ok(), Ordering::Release));
        self.idle.push((buffer, ready));
    }
}

/// Real GPUs first, and on Windows and Linux Vulkan before anything else.
pub fn rank(info: &wgpu::AdapterInfo) -> u32 {
    let device = match info.device_type {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 10,
        wgpu::DeviceType::VirtualGpu | wgpu::DeviceType::Other => 20,
        wgpu::DeviceType::Cpu => 30,
    };
    let api = match info.backend {
        wgpu::Backend::Vulkan | wgpu::Backend::Metal => 0,
        wgpu::Backend::Dx12 => 1,
        _ => 5,
    };
    device + api
}

pub fn backends() -> wgpu::Backends {
    // OpenGL is left out: its compute support is too uneven to rely on.
    wgpu::Backends::from_env().unwrap_or(wgpu::Backends::VULKAN | wgpu::Backends::METAL | wgpu::Backends::DX12)
}

/// A GPU without a window, for snapshots, exports and tests.
pub fn headless() -> Result<(wgpu::AdapterInfo, wgpu::Device, wgpu::Queue), String> {
    headless_within(None, wgpu::Features::empty())
}

/// The same, but pretending to be a graphics card with lower limits, and with
/// these features as far as it has them.
pub fn headless_within(most: Option<&wgpu::Limits>, extra: wgpu::Features) -> Result<(wgpu::AdapterInfo, wgpu::Device, wgpu::Queue), String> {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    desc.backends = backends();
    let instance = wgpu::Instance::new(desc);
    let mut adapters = pollster::block_on(instance.enumerate_adapters(backends()));
    adapters.sort_by_key(|a| rank(&a.get_info()));
    let adapter = adapters.first().ok_or("no graphics card with Vulkan, Metal or DirectX 12 was found")?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: limits(most.unwrap_or(&adapter.limits())),
        required_features: features(adapter) | adapter.features() & extra,
        ..Default::default()
    }))
    .map_err(|e| e.to_string())?;
    Ok((adapter.get_info(), device, queue))
}

fn lut_texture(device: &wgpu::Device, queue: &wgpu::Queue, size: u32, data: &[[f32; 4]]) -> wgpu::TextureView {
    let half: Vec<half::f16> = data.iter().flatten().map(|&v| half::f16::from_f32(v)).collect();
    let bytes: Vec<u8> = half.iter().flat_map(|v| v.to_le_bytes()).collect();
    let extent = wgpu::Extent3d { width: size, height: size, depth_or_array_layers: size };
    let desc = wgpu::TextureDescriptor {
        label: Some("lut"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: Tf::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    };
    device.create_texture_with_data(queue, &desc, wgpu::util::TextureDataOrder::LayerMajor, &bytes).create_view(&Default::default())
}

fn compute_pipeline(device: &wgpu::Device, module: &wgpu::ShaderModule, entry: &str, constants: &[(&str, f64)]) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry),
        layout: None,
        module,
        entry_point: Some(entry),
        compilation_options: wgpu::PipelineCompilationOptions { constants, ..Default::default() },
        cache: None,
    })
}

/// Rebuilds focus and bad pixels the way `fix_pixels` in raw.wgsl does. The
/// processor is much faster at this than a small graphics chip. `rows` allows
/// neighbours above and below.
fn repair(px: &[u16], w: usize, levels: (i32, i32), mask: &Mask, list: &[u32], rows: bool, mut put: impl FnMut(usize, u16)) {
    let (black, white) = (levels.0 as f32, levels.1 as f32);
    let (w, h) = (w as i32, (px.len() / w) as i32);
    let mirror = |v: i32, size: i32| size - 1 - (size - 1 - v.abs()).abs();
    let index = |x: i32, y: i32| (mirror(y, h) * w + mirror(x, w)) as usize;
    let pair = |x: i32, y: i32, dx: i32, dy: i32| {
        let (i, j) = (index(x - dx, y - dy), index(x + dx, y + dy));
        let (a, b) = (px[i] as f32 - black, px[j] as f32 - black);
        // A repaired pixel is no guide, unless there is nothing else.
        match (mask.get(i), mask.get(j)) {
            (true, false) => b,
            (false, true) => a,
            _ => 0.5 * (a + b),
        }
    };
    let beside = |x, y| if rows { 0.5 * (pair(x, y, 1, 0) + pair(x, y, 0, 1)) } else { pair(x, y, 1, 0) };
    let steps = &[(2, 0), (-2, 0), (0, 2), (0, -2)][..if rows { 4 } else { 2 }];
    // Keeps ratios sane in the noise.
    let e = 0.008 * (white - black);
    for &i in list {
        let (x, y) = (i as i32 % w, i as i32 / w);
        let here = beside(x, y);
        let (mut v, mut there, mut weight) = (0.0, 0.0, 0.0);
        for (dx, dy) in steps {
            let (nx, ny) = (x + dx, y + dy);
            let n = index(nx, ny);
            if mask.get(n) {
                continue;
            }
            let b = beside(nx, ny);
            let k = 1.0 / ((b - here).abs() + e);
            v += k * (px[n] as f32 - black);
            there += k * b;
            weight += k;
        }
        if weight > 0.0 {
            let ratio = (here + e).max(e) / (there / weight + e).max(e);
            put(i as usize, ((v / weight + e) * ratio - e + black).clamp(0.0, white).round() as u16);
        }
    }
}

impl Gpu {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, target: Tf) -> Gpu {
        let raw = device.create_shader_module(wgpu::include_wgsl!("shaders/raw.wgsl"));
        let display = device.create_shader_module(wgpu::include_wgsl!("shaders/display.wgsl"));
        let compute = |entry: &str| compute_pipeline(device, &raw, entry, &[]);
        let pipes = Pipelines {
            unpack: compute("unpack"),
            fix_pixels: compute("fix_pixels"),
            noise_columns: compute("noise_columns"),
            noise_rows: compute("noise_rows"),
            noise_apply: compute("noise_apply"),
            dual_iso: compute("dual_iso"),
            chroma_smooth: compute("chroma_smooth"),
            demosaic_simple: compute("demosaic_simple"),
            rcd_directions: compute("rcd_directions"),
            rcd_green: compute("rcd_green"),
            rcd_diagonal: compute("rcd_diagonal"),
            rcd_finish: compute("rcd_finish"),
            half_size: Default::default(),
            dual_base: compute("dual_base"),
        };
        let draw = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("display"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &display,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &display,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(target.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let uniform = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        Gpu {
            device: device.clone(),
            queue: queue.clone(),
            pipes,
            raw,
            draw,
            target_is_srgb: target.is_srgb(),
            raw_params: uniform("raw params", size_of::<RawParams>() as u64),
            view_params: uniform("view params", size_of::<ViewParams>() as u64),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            lut: lut_texture(device, queue, 2, &[[0.0; 4]; 8]),
            lut_size: 0,
            images: None,
            draw_group: None,
        }
    }

    pub fn set_lut(&mut self, lut: Option<&Lut>) {
        if let Some(l) = lut {
            self.lut = lut_texture(&self.device, &self.queue, l.size, &l.data);
        }
        self.lut_size = lut.map_or(0, |l| l.size);
        self.draw_group = None;
    }

    /// Allocates for a newly opened clip. Forgets the previous one.
    pub fn set_clip(&mut self, clip: &Clip) -> Result<(), String> {
        self.images = None;
        self.draw_group = None;
        let (w, h) = (clip.mlv.width, clip.mlv.height);
        let max = self.device.limits().max_texture_dimension_2d;
        if w > max || h > max {
            return Err(format!("this graphics card can't handle {w}x{h} frames"));
        }
        let sized = |label, format, w, h| {
            self.device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let texture = |label, format| sized(label, format, w, h);
        let count = w as u64 * h as u64;
        let storage = |label, size: u64| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size.next_multiple_of(4),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let shared = self.device.features().contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS).then(Shared::default);
        let recorded = if shared.is_some() {
            let b = Shared::buffer(&self.device, count * 2 + 8);
            b.unmap();
            b
        } else {
            storage("recorded", count * 2 + 8)
        };
        self.images = Some(Images {
            size: (w, h),
            raw: [texture("raw a", Tf::R32Float), texture("raw b", Tf::R32Float)],
            green: texture("green", Tf::R32Float),
            directions: texture("directions", Tf::Rgba16Float),
            half_rgb: texture("half rgb", Tf::Rgba16Float),
            rgb: texture("rgb", Tf::Rgba16Float),
            small: sized("small", Tf::Rgba16Float, (w / 2).max(1), (h / 2).max(1)),
            use_small: false,
            // One spare word: unpacking reads a 16-bit word ahead.
            recorded,
            shared,
            dark: None,
            mask: storage("mask", count.div_ceil(32) * 4),
            mask_count: 0,
            mask_bits: Mask::new(0, 0),
            repairs: vec![],
            mask_key: None,
            offsets: storage("noise offsets", (w + h) as u64 * 8),
        });
        self.set_dark_frame(clip);
        Ok(())
    }

    pub fn set_dark_frame(&mut self, clip: &Clip) {
        if let Some(im) = &mut self.images {
            im.dark = clip.dark.as_ref().map(|d| {
                self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("dark frame"),
                    contents: bytemuck::cast_slice(d),
                    usage: wgpu::BufferUsages::STORAGE,
                })
            });
        }
    }

    /// Hands the recorded samples over, with these ones replaced.
    fn upload(&mut self, frame: &Frame, replaced: &[(u32, u16)]) {
        let Some(im) = &mut self.images else { return };
        let b = frame.bytes();
        let whole = (b.len() & !3).min(im.recorded.size() as usize);
        let mut tail = [0u8; 4];
        let rest = b.len().saturating_sub(whole).min(4);
        tail[..rest].copy_from_slice(&b[whole..whole + rest]);
        let has_tail = rest > 0 && whole < im.recorded.size() as usize;
        let Some(shared) = &mut im.shared else {
            let mut changed = std::borrow::Cow::Borrowed(&b[..whole]);
            for (i, v) in replaced {
                let at = *i as usize * 2;
                if at + 2 <= whole {
                    changed.to_mut()[at..at + 2].copy_from_slice(&v.to_le_bytes());
                }
            }
            self.queue.write_buffer(&im.recorded, 0, &changed);
            if has_tail {
                self.queue.write_buffer(&im.recorded, whole as u64, &tail);
            }
            return;
        };
        let _ = self.device.poll(wgpu::PollType::Poll);
        let next = shared.take(&self.device, im.recorded.size());
        if let Ok(mut to) = next.get_mapped_range_mut(..) {
            to.slice(..whole).copy_from_slice(&b[..whole]);
            if has_tail {
                to.slice(whole..whole + 4).copy_from_slice(&tail);
            }
            for (i, v) in replaced {
                let at = *i as usize * 2;
                if at + 2 <= whole {
                    to.slice(at..at + 2).copy_from_slice(&v.to_le_bytes());
                }
            }
        }
        next.unmap();
        shared.give_back(std::mem::replace(&mut im.recorded, next));
    }

    /// Whether [`Gpu::develop`] can work at half size. Some fixes need every
    /// pixel.
    pub fn can_halve(clip: &Clip, fixes: &Fixes) -> bool {
        let every_pixel = fixes.enabled && (fixes.pattern_noise || fixes.chroma_smooth > 0);
        !every_pixel && clip.mlv.width % 2 == 0
    }

    /// Develops a frame. At half size it takes a fraction of the work, see
    /// [`Gpu::can_halve`].
    pub fn develop(&mut self, clip: &Clip, frame: &Frame, fixes: &Fixes, half: bool) {
        let Some(im) = &mut self.images else { return };
        if im.use_small != half {
            im.use_small = half;
            self.draw_group = None;
        }
        let (w, h) = im.size;
        let on = fixes.enabled;

        let key = (frame.pan, on && fixes.focus_pixels, on && fixes.bad_pixels);
        if im.mask_key != Some(key) {
            let mask = clip.mask(key.0, key.1, key.2);
            self.queue.write_buffer(&im.mask, 0, bytemuck::cast_slice(&mask.bits));
            im.mask_count = mask.count;
            im.mask_key = Some(key);
            im.repairs = (0..w * h).filter(|&i| mask.get(i as usize)).collect();
            im.mask_bits = mask;
        }

        let a = &clip.analysis;
        let recorded_dual = a.dual_iso.filter(|_| !frame.single_iso);
        let dual = recorded_dual.filter(|_| on && fixes.dual_iso != Auto::Off);
        let mut replaced = vec![];
        let repaired = half && im.mask_count > 0 && match &frame.samples {
            Samples::Unpacked(px) if px.len() == (w * h) as usize => {
                replaced.reserve(im.repairs.len());
                repair(px, w as usize, (clip.mlv.black, clip.mlv.white), &im.mask_bits, &im.repairs, recorded_dual.is_none(), |i, v| replaced.push((i as u32, v)));
                true
            }
            _ => false,
        };
        self.upload(frame, &replaced);
        let Some(im) = &mut self.images else { return };
        let stripes = on
            && match fixes.stripes {
                Auto::Off => false,
                Auto::Auto => a.stripes_needed,
                Auto::On => true,
            };
        let k = clip.mlv.scale14();
        let (kelvin, tint) = clip.white_balance();
        let g = color::transform(clip.camera, kelvin as f64, tint as f64).gains;
        let params = RawParams {
            size: [w as i32, h as i32],
            bits: frame.bits,
            flags: if on && fixes.dark_frame && im.dark.is_some() { DARK_FRAME } else { 0 }
                | if stripes { STRIPES } else { 0 }
                // Also set when the merge is off, because pixel repair depends on it.
                | if recorded_dual.is_some() { DUAL_ISO } else { 0 }
                | if im.mask_count > 0 && !repaired { REPAIR } else { 0 },
            scale: k,
            black: clip.mlv.black as f32,
            white: (clip.mlv.white - clip.mlv.black) as f32 * k,
            demosaic: (fixes.demosaic == Demosaic::Malvar) as u32,
            dark_row: frame.dark_row.or(a.dual_iso.map(|d| d.dark_row)).unwrap_or(0) as i32,
            diso_gain: dual.map_or(1.0, |d| d.gain),
            diso_black: dual.map_or(0.0, |d| d.low_black),
            chroma: fixes.chroma_smooth as i32,
            stripes: a.stripes,
            gains: [g[0], g[1], g[2], 1.0],
        };
        self.queue.write_buffer(&self.raw_params, 0, bytemuck::bytes_of(&params));

        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            let mut run = |pipe: &wgpu::ComputePipeline, groups: (u32, u32), used: &[(u32, wgpu::BindingResource)]| {
                let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: self.raw_params.as_entire_binding() }];
                entries.extend(used.iter().map(|(b, r)| wgpu::BindGroupEntry { binding: *b, resource: r.clone() }));
                let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &pipe.get_bind_group_layout(0),
                    entries: &entries,
                });
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups(groups.0, groups.1, 1);
            };
            let tex = wgpu::BindingResource::TextureView;
            let tiles = (w.div_ceil(8), h.div_ceil(8));
            let p = &self.pipes;
            let mut cur = 0;

            let dark = im.dark.as_ref().unwrap_or(&im.mask);
            if half {
                let used = [
                    (1, im.recorded.as_entire_binding()),
                    (2, dark.as_entire_binding()),
                    (3, im.mask.as_entire_binding()),
                    (11, tex(&im.small)),
                ];
                let kind = if dual.is_some() { 1 } else if recorded_dual.is_some() { 2 } else { 0 };
                let plain = frame.bits == 16 && params.flags & (DARK_FRAME | STRIPES | REPAIR) == 0;
                let pipe = p.half_size[kind][plain as usize].get_or_init(|| {
                    let constants = [("DUAL", kind as f64), ("PLAIN", plain as u32 as f64)];
                    compute_pipeline(&self.device, &self.raw, "half_size", &constants)
                });
                run(pipe, (w.div_ceil(16), h.div_ceil(16)), &used);
                drop(pass);
                self.queue.submit([enc.finish()]);
                return;
            }
            run(
                &p.unpack,
                tiles,
                &[(1, im.recorded.as_entire_binding()), (2, dark.as_entire_binding()), (7, tex(&im.raw[0]))],
            );
            if im.mask_count > 0 {
                run(&p.fix_pixels, tiles, &[(3, im.mask.as_entire_binding()), (6, tex(&im.raw[cur])), (7, tex(&im.raw[1 - cur]))]);
                cur = 1 - cur;
            }
            // Row statistics are meaningless while two exposures alternate.
            if on && fixes.pattern_noise && recorded_dual.is_none() {
                let off = im.offsets.as_entire_binding();
                run(&p.noise_columns, (w.div_ceil(64), 1), &[(4, off.clone()), (6, tex(&im.raw[cur]))]);
                run(&p.noise_rows, (h.div_ceil(64), 1), &[(4, off.clone()), (6, tex(&im.raw[cur]))]);
                run(&p.noise_apply, tiles, &[(5, off), (6, tex(&im.raw[cur])), (7, tex(&im.raw[1 - cur]))]);
                cur = 1 - cur;
            }
            if recorded_dual.is_some() {
                let pipe = if dual.is_some() { &p.dual_iso } else { &p.dual_base };
                run(pipe, tiles, &[(6, tex(&im.raw[cur])), (7, tex(&im.raw[1 - cur]))]);
                cur = 1 - cur;
            }
            if on && fixes.chroma_smooth > 0 {
                run(&p.chroma_smooth, (w.div_ceil(16), h.div_ceil(16)), &[(6, tex(&im.raw[cur])), (7, tex(&im.raw[1 - cur]))]);
                cur = 1 - cur;
            }
            let src = || (6, tex(&im.raw[cur]));
            if fixes.demosaic == Demosaic::Rcd {
                let (dir, green) = (|| (8, tex(&im.directions)), || (9, tex(&im.green)));
                run(&p.rcd_directions, tiles, &[src(), (11, tex(&im.directions))]);
                run(&p.rcd_green, tiles, &[src(), dir(), (7, tex(&im.green))]);
                run(&p.rcd_diagonal, tiles, &[src(), dir(), green(), (11, tex(&im.half_rgb))]);
                run(&p.rcd_finish, tiles, &[dir(), green(), (10, tex(&im.half_rgb)), (11, tex(&im.rgb))]);
            } else {
                run(&p.demosaic_simple, tiles, &[src(), (11, tex(&im.rgb))]);
            }
        }
        self.queue.submit([enc.finish()]);
    }

    /// Uploads the look. Call before [`Gpu::paint`].
    pub fn prepare(&mut self, clip: &Clip, look: &Look, vp: &Viewport) {
        let Some(im) = &self.images else { return };
        let t = color::transform(clip.camera, look.kelvin as f64, look.tint as f64);
        let (g, m) = (t.gains, t.matrix);
        let scale = if im.use_small { 0.5 } else { 1.0 };
        let size = [im.size.0 as f32 * scale, im.size.1 as f32 * scale];
        let view = ViewParams {
            uv_origin: vp.uv_origin,
            uv_size: vp.uv_size,
            size,
            ratio: std::array::from_fn(|i| size[i] * vp.uv_size[i] / vp.pixels[i].max(1.0)),
            gains: [g[0], g[1], g[2], 0.0],
            matrix: std::array::from_fn(|r| [m[r * 3], m[r * 3 + 1], m[r * 3 + 2], 0.0]),
            exposure: look.exposure.exp2(),
            contrast: look.contrast,
            saturation: look.saturation,
            sharpen: look.sharpen,
            curve: match look.curve {
                Curve::Standard => 0,
                Curve::Rec709 => 1,
                Curve::Log => 2,
                Curve::Linear => 3,
            },
            rebuild: look.rebuild_highlights as u32,
            lut_size: if look.use_lut { self.lut_size as f32 } else { 0.0 },
            to_linear: self.target_is_srgb as u32,
            quick: im.use_small as u32,
            padding: [0; 3],
        };
        self.queue.write_buffer(&self.view_params, 0, bytemuck::bytes_of(&view));
        if self.draw_group.is_none() {
            let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
            self.draw_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("display"),
                layout: &self.draw.get_bind_group_layout(0),
                entries: &[
                    entry(0, self.view_params.as_entire_binding()),
                    entry(1, wgpu::BindingResource::TextureView(if im.use_small { &im.small } else { &im.rgb })),
                    entry(2, wgpu::BindingResource::Sampler(&self.sampler)),
                    entry(3, wgpu::BindingResource::TextureView(&self.lut)),
                ],
            }));
        }
    }

    pub fn paint(&self, pass: &mut wgpu::RenderPass<'static>) {
        if let Some(g) = &self.draw_group {
            pass.set_pipeline(&self.draw);
            pass.set_bind_group(0, g, &[]);
            pass.draw(0..3, 0..1);
        }
    }

    fn paint_into(&self, enc: &mut wgpu::CommandEncoder, view: &wgpu::TextureView) {
        let mut pass = enc
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Default::default(),
                })],
                ..Default::default()
            })
            .forget_lifetime();
        self.paint(&mut pass);
    }

    /// Draws into an RGBA image in memory. The target format given to
    /// [`Gpu::new`] must be `Rgba8Unorm`.
    pub fn render_image(&mut self, clip: &Clip, look: &Look, w: u32, h: u32) -> Result<Vec<u8>, String> {
        self.prepare(clip, look, &Viewport::full(w, h));
        let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
        let tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("image"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Tf::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let stride = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: stride as u64 * h as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        let view = tex.create_view(&Default::default());
        self.paint_into(&mut enc, &view);
        enc.copy_texture_to_buffer(
            tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride), rows_per_image: None },
            },
            size,
        );
        self.queue.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buf.map_async(wgpu::MapMode::Read, .., move |r| drop(tx.send(r)));
        self.wait()?;
        rx.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        let data = buf.get_mapped_range(..).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(w as usize * h as usize * 4);
        data.chunks(stride as usize).for_each(|r| out.extend_from_slice(&r[..w as usize * 4]));
        Ok(out)
    }

    /// Blocks until the GPU has finished everything submitted so far.
    pub fn wait(&self) -> Result<(), String> {
        self.device.poll(wgpu::PollType::wait_indefinitely()).map(|_| ()).map_err(|e| e.to_string())
    }
}
