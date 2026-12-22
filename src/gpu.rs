//! The wgpu side: raw development in compute passes, then one draw call.
//!
//! wgpu runs on Vulkan (Windows, Linux), Metal (macOS) and DirectX 12.

use crate::color;
use crate::decode::Frame;
use crate::lut::Lut;
use crate::player::Clip;
use crate::settings::{Auto, Curve, Demosaic, Fixes, Look};
use bytemuck::{Pod, Zeroable};
use eframe::wgpu;
use wgpu::TextureFormat as Tf;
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
    diso_offset: f32,
    chroma: i32,
    stripes: [f32; 8],
    gains: [f32; 4],
}

const DARK_FRAME: u32 = 1;
const STRIPES: u32 = 2;
const DUAL_ISO: u32 = 4;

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
}

/// Everything sized for one clip.
struct Images {
    size: (u32, u32),
    raw: [wgpu::TextureView; 2],
    green: wgpu::TextureView,
    directions: wgpu::TextureView,
    half_rgb: wgpu::TextureView,
    rgb: wgpu::TextureView,
    recorded: wgpu::Buffer,
    dark: Option<wgpu::Buffer>,
    mask: wgpu::Buffer,
    mask_count: usize,
    /// What the mask was built for: pan position, focus fix, bad pixel fix.
    mask_key: Option<((u16, u16), bool, bool)>,
    offsets: wgpu::Buffer,
}

/// Buffers for one picture on its way back from the graphics card.
struct Slot {
    size: (u32, u32),
    view: wgpu::TextureView,
    video: wgpu::Buffer,
    readback: wgpu::Buffer,
    group: wgpu::BindGroup,
}

/// A picture the graphics card is still working on.
pub struct Pending {
    slot: Slot,
    submission: wgpu::SubmissionIndex,
    mapped: std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
}

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipes: Pipelines,
    draw: wgpu::RenderPipeline,
    target_is_srgb: bool,
    raw_params: wgpu::Buffer,
    view_params: wgpu::Buffer,
    sampler: wgpu::Sampler,
    lut: wgpu::TextureView,
    lut_size: u32,
    images: Option<Images>,
    draw_group: Option<wgpu::BindGroup>,
    to_i420: wgpu::ComputePipeline,
    free_slots: Vec<Slot>,
}

/// Limits to request: defaults, raised where large sensors need it.
pub fn limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    let a = adapter.limits();
    let d = wgpu::Limits::default();
    wgpu::Limits {
        max_texture_dimension_2d: a.max_texture_dimension_2d.max(d.max_texture_dimension_2d),
        max_storage_buffer_binding_size: a.max_storage_buffer_binding_size.max(d.max_storage_buffer_binding_size),
        max_buffer_size: a.max_buffer_size.max(d.max_buffer_size),
        ..d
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
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
    desc.backends = backends();
    let instance = wgpu::Instance::new(desc);
    let mut adapters = pollster::block_on(instance.enumerate_adapters(backends()));
    adapters.sort_by_key(|a| rank(&a.get_info()));
    let adapter = adapters.first().ok_or("no graphics card with Vulkan, Metal or DirectX 12 was found")?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: limits(adapter),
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

impl Gpu {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, target: Tf) -> Gpu {
        let raw = device.create_shader_module(wgpu::include_wgsl!("shaders/raw.wgsl"));
        let display = device.create_shader_module(wgpu::include_wgsl!("shaders/display.wgsl"));
        let compute = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &raw,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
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
        let i420 = device.create_shader_module(wgpu::include_wgsl!("shaders/i420.wgsl"));
        let to_i420 = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("i420"),
            layout: None,
            module: &i420,
            entry_point: Some("i420"),
            compilation_options: Default::default(),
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
            to_i420,
            free_slots: vec![],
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
        let texture = |label, format| {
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
        let count = w as u64 * h as u64;
        let storage = |label, size: u64| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size.next_multiple_of(4),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        self.images = Some(Images {
            size: (w, h),
            raw: [texture("raw a", Tf::R32Float), texture("raw b", Tf::R32Float)],
            green: texture("green", Tf::R32Float),
            directions: texture("directions", Tf::Rgba16Float),
            half_rgb: texture("half rgb", Tf::Rgba16Float),
            rgb: texture("rgb", Tf::Rgba16Float),
            // One spare word: unpacking reads a 16-bit word ahead.
            recorded: storage("recorded", count * 2 + 8),
            dark: None,
            mask: storage("mask", count.div_ceil(32) * 4),
            mask_count: 0,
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

    pub fn upload(&self, frame: &Frame) {
        let Some(im) = &self.images else { return };
        let b = frame.bytes();
        let whole = (b.len() & !3).min(im.recorded.size() as usize);
        self.queue.write_buffer(&im.recorded, 0, &b[..whole]);
        if whole < b.len() {
            let mut tail = [0u8; 4];
            tail[..b.len() - whole].copy_from_slice(&b[whole..]);
            self.queue.write_buffer(&im.recorded, whole as u64, &tail);
        }
    }

    /// Develops the frame passed to the last [`Gpu::upload`].
    pub fn develop(&mut self, clip: &Clip, frame: &Frame, fixes: &Fixes) {
        let Some(im) = &mut self.images else { return };
        let (w, h) = im.size;
        let on = fixes.enabled;

        let key = (frame.pan, on && fixes.focus_pixels, on && fixes.bad_pixels);
        if im.mask_key != Some(key) {
            let mask = clip.mask(key.0, key.1, key.2);
            self.queue.write_buffer(&im.mask, 0, bytemuck::cast_slice(&mask.bits));
            im.mask_count = mask.count;
            im.mask_key = Some(key);
        }

        let a = &clip.analysis;
        let dual = a.dual_iso.filter(|_| on && fixes.dual_iso != Auto::Off);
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
                | if a.dual_iso.is_some() { DUAL_ISO } else { 0 },
            scale: k,
            black: clip.mlv.black as f32,
            white: (clip.mlv.white - clip.mlv.black) as f32 * k,
            demosaic: (fixes.demosaic == Demosaic::Malvar) as u32,
            dark_row: frame.dark_row.or(a.dual_iso.map(|d| d.dark_row)).unwrap_or(0) as i32,
            diso_gain: dual.map_or(1.0, |d| d.gain),
            diso_offset: dual.map_or(0.0, |d| d.offset),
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
            if on && fixes.pattern_noise && a.dual_iso.is_none() {
                let off = im.offsets.as_entire_binding();
                run(&p.noise_columns, (w.div_ceil(64), 1), &[(4, off.clone()), (6, tex(&im.raw[cur]))]);
                run(&p.noise_rows, (h.div_ceil(64), 1), &[(4, off.clone()), (6, tex(&im.raw[cur]))]);
                run(&p.noise_apply, tiles, &[(5, off), (6, tex(&im.raw[cur])), (7, tex(&im.raw[1 - cur]))]);
                cur = 1 - cur;
            }
            if dual.is_some() {
                run(&p.dual_iso, tiles, &[(6, tex(&im.raw[cur])), (7, tex(&im.raw[1 - cur]))]);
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
        let size = [im.size.0 as f32, im.size.1 as f32];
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
        };
        self.queue.write_buffer(&self.view_params, 0, bytemuck::bytes_of(&view));
        if self.draw_group.is_none() {
            let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
            self.draw_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("display"),
                layout: &self.draw.get_bind_group_layout(0),
                entries: &[
                    entry(0, self.view_params.as_entire_binding()),
                    entry(1, wgpu::BindingResource::TextureView(&im.rgb)),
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

    fn new_slot(&self, w: u32, h: u32) -> Slot {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("picture"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Tf::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        // From 0..1 to the 219 and 224 steps of limited range.
        let (r, b) = (0.2126, 0.0722);
        let g = 1.0 - r - b;
        let y = [r, g, b].map(|v: f32| v * 219.0);
        let cb = [-r, -g, 1.0 - b].map(|v| v * 112.0 / (1.0 - b));
        let cr = [1.0 - r, -g, -b].map(|v| v * 112.0 / (1.0 - r));
        let mut params = bytemuck::cast_slice::<u32, u8>(&[w, h, 0, 0]).to_vec();
        for k in [y, cb, cr] {
            params.extend(bytemuck::cast_slice::<f32, u8>(&[k[0], k[1], k[2], 0.0]));
        }
        let params = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("i420 params"),
            contents: &params,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let buffer = |label, usage| {
            let size = (w as u64 * h as u64 / 2 * 3).next_multiple_of(4);
            self.device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false })
        };
        let video = buffer("i420", wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let readback = buffer("i420 readback", wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("i420"),
            layout: &self.to_i420.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: video.as_entire_binding() },
            ],
        });
        Slot { size: (w, h), view, video, readback, group }
    }

    /// Starts drawing the developed frame as I420 video, BT.709 and limited
    /// range. Both sides must be even. Returns at once; more frames can be
    /// started before this one is collected.
    pub fn start_i420(&mut self, clip: &Clip, look: &Look, w: u32, h: u32) -> Pending {
        self.prepare(clip, look, &Viewport::full(w, h));
        let slot = match self.free_slots.iter().position(|s| s.size == (w, h)) {
            Some(i) => self.free_slots.swap_remove(i),
            None => self.new_slot(w, h),
        };
        let mut enc = self.device.create_command_encoder(&Default::default());
        self.paint_into(&mut enc, &slot.view);
        // Submitted on its own: the software driver of Mesa 23.2 doesn't
        // wait for the drawing when both are in one command buffer.
        self.queue.submit([enc.finish()]);
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.to_i420);
            pass.set_bind_group(0, &slot.group, &[]);
            // Rows of 1024 groups, as the shader expects.
            let groups = (slot.video.size() / 4).div_ceil(64) as u32;
            pass.dispatch_workgroups(groups.min(1024), groups.div_ceil(1024), 1);
        }
        enc.copy_buffer_to_buffer(&slot.video, 0, &slot.readback, 0, slot.video.size());
        let submission = self.queue.submit([enc.finish()]);
        let (tx, mapped) = std::sync::mpsc::channel();
        slot.readback.map_async(wgpu::MapMode::Read, .., move |r| drop(tx.send(r)));
        Pending { slot, submission, mapped }
    }

    /// Waits for a picture and copies it out.
    pub fn finish_i420(&mut self, p: Pending) -> Result<Vec<u8>, String> {
        let wait = wgpu::PollType::Wait { submission_index: Some(p.submission), timeout: None };
        self.device.poll(wait).map_err(|e| e.to_string())?;
        p.mapped.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        let (w, h) = p.slot.size;
        let data = p.slot.readback.get_mapped_range(..).map_err(|e| e.to_string())?;
        let out = data[..w as usize * h as usize / 2 * 3].to_vec();
        drop(data);
        p.slot.readback.unmap();
        self.free_slots.push(p.slot);
        Ok(out)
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
