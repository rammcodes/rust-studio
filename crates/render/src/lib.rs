//! Draws finished frames on the GPU. Works the same for preview and export.

mod cursor_art;

pub use wgpu;

use anyhow::{anyhow, Context, Result};
use bytemuck::{Pod, Zeroable};
use studio_core::{
    project::{parse_hex, Project},
    recording::{CursorShape, Meta},
    Scene, Timeline,
};
use wgpu::util::DeviceExt;

/// Must match `MAX_SAMPLES` in shader.wgsl.
const MAX_SAMPLES: usize = 32;
const SCREEN_MIPS: u32 = 3;
const SCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const OUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct Sample {
    camera: [f32; 4],
    cursor: [f32; 4],
}

/// Layout must match `Frame` in shader.wgsl.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Frame {
    out_size: [f32; 2],
    card_pos: [f32; 2],
    card_size: [f32; 2],
    radius: f32,
    shadow: f32,
    colours: [[f32; 4]; 4],
    ring: [f32; 4],
    capture_scale: f32,
    ring_width: f32,
    cursor_shape: u32,
    camera_samples: u32,
    cursor_samples: u32,
    art_scale: f32,
    art_size: f32,
    art_origin: f32,
    samples: [Sample; MAX_SAMPLES],
}

/// An opened graphics card. Cheap to clone; clones share the same device.
#[derive(Clone)]
pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl Gpu {
    pub fn open() -> Result<Self> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let (adapter, device, queue) = open_gpu(&instance)?;
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
        })
    }

    pub fn name(&self) -> String {
        let info = self.adapter.get_info();
        format!("{} ({})", info.name, info.backend)
    }

    pub fn max_size(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    mip_pipeline: wgpu::RenderPipeline,
    mip_binds: Vec<(wgpu::BindGroup, wgpu::TextureView)>,
    bind: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    screen: wgpu::Texture,
    target: wgpu::Texture,
    readback: wgpu::Buffer,
    size: (u32, u32),
    ui_scale: f32,
    /// Captured pixels per video pixel; above 1 when previewing small.
    shrink: f32,
    colours: [[f32; 4]; 4],
    radius: f32,
    shadow: f32,
    motion_blur: f64,
}

impl Renderer {
    /// `video` is the size of the frames given to [`Self::set_screen`], which
    /// may be smaller than the capture.
    pub fn new(
        gpu: &Gpu,
        (width, height): (u32, u32),
        video: (u32, u32),
        meta: &Meta,
        project: &Project,
    ) -> Result<Self> {
        let smallest = width.min(height).min(video.0).min(video.1);
        let biggest = width.max(height).max(video.0).max(video.1);
        anyhow::ensure!(smallest > 0, "video size must not be zero");
        anyhow::ensure!(
            biggest <= gpu.max_size(),
            "this graphics card cannot handle images wider than {}px",
            gpu.max_size()
        );
        let (device, queue) = (gpu.device.clone(), gpu.queue.clone());

        let texture = |label, w, h, layers, mips, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: layers,
                },
                mip_level_count: mips,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        use wgpu::TextureUsages as U;
        let mips = SCREEN_MIPS.min(video.0.min(video.1).ilog2() + 1);
        let screen = texture(
            "screen",
            video.0,
            video.1,
            1,
            mips,
            SCREEN_FORMAT,
            U::TEXTURE_BINDING | U::COPY_DST | U::RENDER_ATTACHMENT,
        );
        let target = texture(
            "target",
            width,
            height,
            1,
            1,
            OUT_FORMAT,
            U::RENDER_ATTACHMENT | U::COPY_SRC | U::TEXTURE_BINDING,
        );
        let cursors = upload_cursors(&device, &queue);

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame"),
            size: size_of::<Frame>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: padded_row(width) as u64 * height as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let pipeline = pipeline(
            &device,
            "frame",
            wgpu::include_wgsl!("shader.wgsl"),
            OUT_FORMAT,
        );
        let mip_pipeline = self::pipeline(
            &device,
            "mip",
            wgpu::include_wgsl!("mip.wgsl"),
            SCREEN_FORMAT,
        );

        let array_view = cursors.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                entry(0, uniforms.as_entire_binding()),
                entry(
                    1,
                    wgpu::BindingResource::TextureView(&screen.create_view(&Default::default())),
                ),
                entry(2, wgpu::BindingResource::TextureView(&array_view)),
                entry(3, wgpu::BindingResource::Sampler(&sampler)),
            ],
        });
        let level = |i| {
            screen.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: i,
                mip_level_count: Some(1),
                ..Default::default()
            })
        };
        let mip_binds = (1..mips)
            .map(|i| {
                let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("mip"),
                    layout: &mip_pipeline.get_bind_group_layout(0),
                    entries: &[
                        entry(0, wgpu::BindingResource::TextureView(&level(i - 1))),
                        entry(1, wgpu::BindingResource::Sampler(&sampler)),
                    ],
                });
                (bind, level(i))
            })
            .collect();

        let mut renderer = Self {
            pipeline,
            mip_pipeline,
            mip_binds,
            bind,
            uniforms,
            screen,
            target,
            readback,
            size: (width, height),
            ui_scale: meta.ui_scale as f32,
            shrink: meta.width as f32 / video.0 as f32,
            colours: [[0.0; 4]; 4],
            radius: 0.0,
            shadow: 0.0,
            motion_blur: 0.0,
            device,
            queue,
        };
        renderer.set_style(project)?;
        Ok(renderer)
    }

    /// Applies background, corner, shadow and blur settings.
    pub fn set_style(&mut self, project: &Project) -> Result<()> {
        let bg = &project.background;
        let hexes = [
            &bg.top_left,
            &bg.top_right,
            &bg.bottom_left,
            &bg.bottom_right,
        ];
        for (out, hex) in self.colours.iter_mut().zip(hexes) {
            let [r, g, b] =
                parse_hex(hex).ok_or_else(|| anyhow!("'{hex}' is not a #rrggbb colour"))?;
            *out = [r, g, b, 1.0];
        }
        let short = self.size.0.min(self.size.1) as f64;
        // A sharp corner still needs a hair of radius for clean edges.
        self.radius = (project.corner_radius.clamp(0.0, 0.5) * short).max(0.01) as f32;
        self.shadow = project.shadow.clamp(0.0, 1.0) as f32;
        self.motion_blur = project.motion_blur.clamp(0.0, 1.0);
        Ok(())
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The finished picture, for showing on screen.
    pub fn target_view(&self) -> wgpu::TextureView {
        self.target.create_view(&Default::default())
    }

    /// Replaces the recording's current video frame (tightly packed RGBA).
    pub fn set_screen(&self, rgba: &[u8]) {
        let size = self.screen.size();
        self.queue.write_texture(
            self.screen.as_image_copy(),
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * 4),
                rows_per_image: None,
            },
            size,
        );
        let mut enc = self.device.create_command_encoder(&Default::default());
        for (bind, view) in &self.mip_binds {
            draw(&mut enc, view, &self.mip_pipeline, bind);
        }
        self.queue.submit([enc.finish()]);
    }

    /// Draws the frame at time `t`, leaving it on the GPU.
    pub fn draw(&self, timeline: &Timeline, t: f64, fps: f64) {
        let enc = self.encode(timeline, t, fps);
        self.queue.submit([enc.finish()]);
    }

    fn encode(&self, timeline: &Timeline, t: f64, fps: f64) -> wgpu::CommandEncoder {
        let frame = self.describe(timeline, t, fps);
        self.queue
            .write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&frame));
        let mut enc = self.device.create_command_encoder(&Default::default());
        draw(&mut enc, &self.target_view(), &self.pipeline, &self.bind);
        enc
    }

    /// Draws the frame at time `t` and copies it into `out` as packed RGBA.
    pub fn render(&self, timeline: &Timeline, t: f64, fps: f64, out: &mut Vec<u8>) -> Result<()> {
        let mut enc = self.encode(timeline, t, fps);
        let (w, h) = self.size;
        enc.copy_texture_to_buffer(
            self.target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row(w)),
                    rows_per_image: None,
                },
            },
            self.target.size(),
        );
        self.queue.submit([enc.finish()]);

        let (tx, rx) = std::sync::mpsc::channel();
        self.readback.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .context("waiting for the GPU")?;
        rx.recv()
            .context("GPU never answered")?
            .context("reading the frame back")?;
        out.clear();
        {
            let data = self
                .readback
                .get_mapped_range(..)
                .context("reading the frame back")?;
            for row in data.chunks_exact(padded_row(w) as usize).take(h as usize) {
                out.extend_from_slice(&row[..w as usize * 4]);
            }
        }
        self.readback.unmap();
        Ok(())
    }

    fn describe(&self, timeline: &Timeline, t: f64, fps: f64) -> Frame {
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let layout = &timeline.layout;
        let px = |x: f64, y: f64| [x as f32 * w, y as f32 * h];

        // Look at where things are across the time the shutter is open.
        let shutter = self.motion_blur / fps;
        let scenes: Vec<Scene> = (0..MAX_SAMPLES)
            .map(|i| timeline.at(t + ((i as f64 + 0.5) / MAX_SAMPLES as f64 - 0.5) * shutter))
            .collect();
        let samples = std::array::from_fn(|i| {
            let s = &scenes[i];
            let [x, y] = px(s.cursor.x, s.cursor.y);
            Sample {
                camera: [
                    s.camera.centre.x as f32,
                    s.camera.centre.y as f32,
                    s.camera.width as f32,
                    0.0,
                ],
                cursor: [x, y, s.cursor_scale as f32, 0.0],
            }
        });

        let (first, last) = (&scenes[0], &scenes[MAX_SAMPLES - 1]);
        // How far a canvas point travels across the output, in pixels.
        let travel = |a: (f64, f64), b: (f64, f64)| {
            let on_screen = |s: &Scene, p: (f64, f64)| {
                let c = &s.camera;
                (
                    (p.0 - c.centre.x) / c.width * w as f64,
                    (p.1 - c.centre.y) / c.width * h as f64,
                )
            };
            let (a, b) = (on_screen(first, a), on_screen(last, b));
            (a.0 - b.0).hypot(a.1 - b.1)
        };
        let c = first.camera;
        let corners = [(-0.5, -0.5), (0.5, -0.5), (-0.5, 0.5), (0.5, 0.5)]
            .map(|(x, y)| (c.centre.x + x * c.width, c.centre.y + y * c.width));
        let camera_px = corners.iter().map(|&p| travel(p, p)).fold(0.0, f64::max);
        let cursor_px = travel(
            (first.cursor.x, first.cursor.y),
            (last.cursor.x, last.cursor.y),
        );
        let count = |px: f64| ((px / 1.25).ceil() as u32).clamp(1, MAX_SAMPLES as u32);

        let mid = &scenes[MAX_SAMPLES / 2];
        let scale = layout.scale as f32;
        let ui = scale * self.ui_scale;
        let ring = mid.ring.map_or([0.0; 4], |r| {
            let grow = 1.0 - (1.0 - r.progress as f32).powi(3);
            let [x, y] = px(r.centre.x, r.centre.y);
            [
                x,
                y,
                (6.0 + 20.0 * grow) * ui,
                0.5 * (1.0 - r.progress as f32).powi(2),
            ]
        });
        Frame {
            out_size: [w, h],
            card_pos: px(layout.origin.x, layout.origin.y),
            card_size: px(layout.size.x, layout.size.y),
            radius: self.radius,
            shadow: self.shadow,
            colours: self.colours,
            ring,
            capture_scale: scale * self.shrink,
            ring_width: 2.6 * ui,
            cursor_shape: match mid.shape {
                CursorShape::Arrow => 0,
                CursorShape::Hand => 1,
                CursorShape::Text => 2,
            },
            camera_samples: count(camera_px),
            cursor_samples: if mid.cursor_visible {
                count(cursor_px)
            } else {
                0
            },
            art_scale: cursor_art::TEXELS_PER_UNIT,
            art_size: cursor_art::UNITS,
            art_origin: cursor_art::ORIGIN,
            samples,
        }
    }
}

/// Opens the fastest GPU that works. Drivers can be listed and still fail to
/// open, so keep trying: a slow software renderer beats an error message.
fn open_gpu(instance: &wgpu::Instance) -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    let mut adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
    adapters.sort_by_key(|a| match a.get_info().device_type {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::VirtualGpu => 2,
        wgpu::DeviceType::Other => 3,
        wgpu::DeviceType::Cpu => 4,
    });
    let mut problems = String::new();
    for adapter in adapters {
        let opened = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits {
                max_texture_dimension_2d: adapter.limits().max_texture_dimension_2d,
                ..Default::default()
            },
            ..Default::default()
        }));
        let info = adapter.get_info();
        match opened {
            Ok((device, queue)) => return Ok((adapter, device, queue)),
            Err(e) => problems += &format!("\n  {} ({}): {e}", info.name, info.backend),
        }
    }
    if problems.is_empty() {
        problems = "\n  none found; try updating your graphics driver".into();
    }
    Err(anyhow!("no usable graphics card:{problems}"))
}

fn padded_row(width: u32) -> u32 {
    (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

fn entry(binding: u32, resource: wgpu::BindingResource) -> wgpu::BindGroupEntry {
    wgpu::BindGroupEntry { binding, resource }
}

fn pipeline(
    device: &wgpu::Device,
    label: &str,
    source: wgpu::ShaderModuleDescriptor,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(source);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn draw(
    enc: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    pipeline: &wgpu::RenderPipeline,
    bind: &wgpu::BindGroup,
) {
    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, bind, &[]);
    pass.draw(0..3, 0..1);
}

fn upload_cursors(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::Texture {
    const MIPS: u32 = 6;
    let mut data = Vec::new();
    for art in cursor_art::all() {
        let mut level = art.data().to_vec();
        let mut n = cursor_art::CELL as usize;
        for _ in 0..MIPS {
            data.extend_from_slice(&level);
            level = halve(&level, n);
            n /= 2;
        }
    }
    device.create_texture_with_data(
        queue,
        &wgpu::TextureDescriptor {
            label: Some("cursors"),
            size: wgpu::Extent3d {
                width: cursor_art::CELL,
                height: cursor_art::CELL,
                depth_or_array_layers: 3,
            },
            mip_level_count: MIPS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &data,
    )
}

fn halve(src: &[u8], n: usize) -> Vec<u8> {
    let half = n / 2;
    let mut out = Vec::with_capacity(half * half * 4);
    for y in 0..half {
        for x in 0..half {
            for c in 0..4 {
                let at = |dx: usize, dy: usize| src[((y * 2 + dy) * n + x * 2 + dx) * 4 + c] as u32;
                out.push(((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use studio_core::recording::{Event, Recording, TimedEvent};

    /// Needs a graphics driver; a software one is fine. This also catches the
    /// `Frame` struct and the shader disagreeing about their layout.
    #[test]
    fn draws_background_recording_and_cursor_in_the_right_places() {
        let meta = Meta {
            width: 320,
            height: 180,
            ..Default::default()
        };
        let at = Event::Move { x: 160.0, y: 90.0 };
        let rec = Recording::new(meta, vec![TimedEvent { t: 0.0, event: at }]);
        let mut project = Project {
            padding: 0.1,
            shadow: 0.0,
            ..Default::default()
        };
        let bg = &mut project.background;
        for c in [
            &mut bg.top_left,
            &mut bg.top_right,
            &mut bg.bottom_left,
            &mut bg.bottom_right,
        ] {
            *c = "#2040c0".into();
        }
        let timeline = Timeline::new(&rec, &project, 640, 360);
        let renderer = Renderer::new(
            &Gpu::open().unwrap(),
            (640, 360),
            (320, 180),
            &rec.meta,
            &project,
        )
        .unwrap();
        // Left half red, right half green.
        let screen: Vec<u8> = (0..320 * 180)
            .flat_map(|i| {
                if i % 320 < 160 {
                    [200, 0, 0, 255]
                } else {
                    [0, 200, 0, 255]
                }
            })
            .collect();
        renderer.set_screen(&screen);
        let mut out = Vec::new();
        renderer.render(&timeline, 0.5, 60.0, &mut out).unwrap();
        let near = |x: usize, y: usize, want: [i32; 3]| {
            let px = &out[(y * 640 + x) * 4..][..3];
            let ok = px.iter().zip(want).all(|(a, b)| (*a as i32 - b).abs() <= 2);
            assert!(ok, "pixel {x},{y} is {px:?}, expected {want:?}");
        };
        near(5, 5, [0x20, 0x40, 0xc0]);
        near(100, 180, [200, 0, 0]);
        near(540, 180, [0, 200, 0]);
        near(327, 200, [12, 12, 12]); // inside the arrow
    }
}
