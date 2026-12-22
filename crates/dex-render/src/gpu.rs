//! Core `wgpu` / Vulkan video + HUD rendering engine supporting both live Wayland/X11 surfaces
//! and offscreen headless Vulkan rendering (for `--benchmark` and automated GPU tests).

use crate::hud::{
    build_font_atlas_r8, GlyphInstance, HudOverlay, ATLAS_HEIGHT, ATLAS_WIDTH, MAX_HUD_INSTANCES,
};
use bytemuck::{Pod, Zeroable};
use dex_core::{DexError, FrameRenderer, HwAccelKind, Result, TelemetrySnapshot};
use dex_media::{FrameStorage, VideoFrame};
use std::path::Path;
use tracing::{debug, info};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct VideoUniforms {
    rect: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct HudUniforms {
    screen_size: [f32; 2],
    _pad: [f32; 2],
}

/// Summary of the discovered Vulkan GPU adapter.
#[derive(Debug, Clone, serde::Serialize)]
pub struct GpuAdapterReport {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
    pub driver_info: String,
}

/// Probe the preferred Vulkan adapter via `wgpu` without opening a display window.
pub fn probe_vulkan_adapter() -> Option<GpuAdapterReport> {
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        ..Default::default()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .or_else(|| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: true,
        }))
    })?;

    let info = adapter.get_info();
    Some(GpuAdapterReport {
        name: info.name,
        backend: format!("{:?}", info.backend),
        device_type: format!("{:?}", info.device_type),
        driver: info.driver,
        driver_info: info.driver_info,
    })
}

/// Reusable `wgpu` Vulkan rendering engine for NV12 video frames and HUD overlay.
pub struct WgpuVideoEngine {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub target_format: wgpu::TextureFormat,
    video_pipeline: wgpu::RenderPipeline,
    video_bgl: wgpu::BindGroupLayout,
    video_bind_group: wgpu::BindGroup,
    video_uniform_buf: wgpu::Buffer,
    sampler: wgpu::Sampler,
    y_tex: wgpu::Texture,
    uv_tex: wgpu::Texture,
    video_w: u32,
    video_h: u32,

    hud_pipeline: wgpu::RenderPipeline,
    hud_bind_group: wgpu::BindGroup,
    hud_uniform_buf: wgpu::Buffer,
    hud_instance_buf: wgpu::Buffer,
    pub hud: HudOverlay,
    target_w: u32,
    target_h: u32,
}

impl WgpuVideoEngine {
    pub fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        target_format: wgpu::TextureFormat,
        target_w: u32,
        target_h: u32,
        hud_visible: bool,
    ) -> Self {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("dex-linear-sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let video_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("dex-video-bgl"),
            entries: &[
                tex_layout_entry(0),
                tex_layout_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let video_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("dex-video-uniforms"),
            size: std::mem::size_of::<VideoUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let video_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("dex-video-nv12-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("video.wgsl").into()),
        });

        let video_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("dex-video-pl"),
            bind_group_layouts: &[&video_bgl],
            push_constant_ranges: &[],
        });

        let video_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("dex-video-pipeline"),
            layout: Some(&video_pl),
            vertex: wgpu::VertexState {
                module: &video_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &video_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        // Initial 2x2 NV12 placeholder textures (resized on first decoded frame).
        let (y_tex, uv_tex, video_bind_group) =
            create_nv12_resources(&device, &video_bgl, &sampler, &video_uniform_buf, 2, 2);

        // HUD atlas + instanced pipeline.
        let font_atlas_data = build_font_atlas_r8();
        let font_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dex-hud-font-atlas"),
            size: wgpu::Extent3d {
                width: ATLAS_WIDTH,
                height: ATLAS_HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &font_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &font_atlas_data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(ATLAS_WIDTH),
                rows_per_image: Some(ATLAS_HEIGHT),
            },
            wgpu::Extent3d {
                width: ATLAS_WIDTH,
                height: ATLAS_HEIGHT,
                depth_or_array_layers: 1,
            },
        );
        let font_view = font_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let nearest_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("dex-hud-nearest"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let hud_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("dex-hud-bgl"),
            entries: &[
                tex_layout_entry(0),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let hud_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("dex-hud-uniforms"),
            size: std::mem::size_of::<HudUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let hud_instance_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("dex-hud-instances"),
            size: (std::mem::size_of::<GlyphInstance>() * MAX_HUD_INSTANCES) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let hud_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("dex-hud-bg"),
            layout: &hud_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&font_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&nearest_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: hud_uniform_buf.as_entire_binding(),
                },
            ],
        });

        let hud_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("dex-hud-shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("hud.wgsl").into()),
        });

        let hud_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("dex-hud-pl"),
            bind_group_layouts: &[&hud_bgl],
            push_constant_ranges: &[],
        });

        let hud_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("dex-hud-pipeline"),
            layout: Some(&hud_pl),
            vertex: wgpu::VertexState {
                module: &hud_shader,
                entry_point: Some("vs_main"),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<GlyphInstance>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &[
                        wgpu::VertexAttribute {
                            offset: 0,
                            shader_location: 0,
                            format: wgpu::VertexFormat::Float32x4,
                        },
                        wgpu::VertexAttribute {
                            offset: 16,
                            shader_location: 1,
                            format: wgpu::VertexFormat::Float32x4,
                        },
                        wgpu::VertexAttribute {
                            offset: 32,
                            shader_location: 2,
                            format: wgpu::VertexFormat::Float32x4,
                        },
                    ],
                }],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &hud_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let engine = Self {
            device,
            queue,
            target_format,
            video_pipeline,
            video_bgl,
            video_bind_group,
            video_uniform_buf,
            sampler,
            y_tex,
            uv_tex,
            video_w: 2,
            video_h: 2,
            hud_pipeline,
            hud_bind_group,
            hud_uniform_buf,
            hud_instance_buf,
            hud: HudOverlay::new(hud_visible),
            target_w: target_w.max(1),
            target_h: target_h.max(1),
        };
        engine.update_uniforms();
        engine
    }

    pub fn set_target_size(&mut self, width: u32, height: u32) {
        self.target_w = width.max(1);
        self.target_h = height.max(1);
        self.update_uniforms();
    }

    pub fn video_dimensions(&self) -> (u32, u32) {
        (self.video_w, self.video_h)
    }

    /// Upload a decoded [`VideoFrame`] to GPU textures (recreating textures only if resolution changed).
    pub fn upload_frame(&mut self, frame: &VideoFrame) {
        if frame.width != self.video_w || frame.height != self.video_h {
            let (y, uv, bg) = create_nv12_resources(
                &self.device,
                &self.video_bgl,
                &self.sampler,
                &self.video_uniform_buf,
                frame.width,
                frame.height,
            );
            self.y_tex = y;
            self.uv_tex = uv;
            self.video_bind_group = bg;
            self.video_w = frame.width;
            self.video_h = frame.height;
            self.update_uniforms();
        }

        match &frame.storage {
            FrameStorage::Nv12 {
                y_plane,
                uv_plane,
                y_stride,
                uv_stride,
            } => {
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.y_tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    y_plane,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(*y_stride),
                        rows_per_image: Some(frame.height),
                    },
                    wgpu::Extent3d {
                        width: frame.width,
                        height: frame.height,
                        depth_or_array_layers: 1,
                    },
                );

                let uv_w = frame.width.div_ceil(2);
                let uv_h = frame.height.div_ceil(2);
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.uv_tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    uv_plane,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(*uv_stride),
                        rows_per_image: Some(uv_h),
                    },
                    wgpu::Extent3d {
                        width: uv_w,
                        height: uv_h,
                        depth_or_array_layers: 1,
                    },
                );
            }
            FrameStorage::DmaBuf { descriptor, .. } => {
                debug!(
                    "DMA-BUF frame {}x{} fourcc=0x{:08x} planes={}",
                    descriptor.width,
                    descriptor.height,
                    descriptor.drm_fourcc,
                    descriptor.num_planes
                );
                if descriptor.num_planes >= 2 {
                    let y_p = descriptor.planes[0];
                    let uv_p = descriptor.planes[1];
                    let uv_w = frame.width.div_ceil(2);
                    let uv_h = frame.height.div_ceil(2);
                    upload_dmabuf_plane(
                        &self.queue,
                        &self.y_tex,
                        y_p.fd,
                        y_p.offset as usize,
                        y_p.stride,
                        frame.width,
                        frame.height,
                    );
                    upload_dmabuf_plane(
                        &self.queue,
                        &self.uv_tex,
                        uv_p.fd,
                        uv_p.offset as usize,
                        uv_p.stride,
                        uv_w,
                        uv_h,
                    );
                }
            }
            FrameStorage::Rgba8 { .. } => {}
        }
    }

    /// Encode and submit the single-pass GPU video + HUD draw call into `view`.
    pub fn render_into_view(
        &mut self,
        view: &wgpu::TextureView,
        telemetry: &TelemetrySnapshot,
        backend: HwAccelKind,
        scale_factor: f32,
    ) {
        let hud_instances =
            self.hud
                .build(telemetry, self.video_w, self.video_h, backend, scale_factor);
        let hud_count = hud_instances.len() as u32;
        if hud_count > 0 {
            self.queue.write_buffer(
                &self.hud_instance_buf,
                0,
                bytemuck::cast_slice(hud_instances),
            );
        }

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("dex-frame-encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("dex-video-hud-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.03,
                            g: 0.04,
                            b: 0.06,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });

            pass.set_pipeline(&self.video_pipeline);
            pass.set_bind_group(0, &self.video_bind_group, &[]);
            pass.draw(0..6, 0..1);

            if hud_count > 0 {
                pass.set_pipeline(&self.hud_pipeline);
                pass.set_bind_group(0, &self.hud_bind_group, &[]);
                pass.set_vertex_buffer(0, self.hud_instance_buf.slice(..));
                pass.draw(0..6, 0..hud_count);
            }
        }
        self.queue.submit(std::iter::once(encoder.finish()));
    }

    fn update_uniforms(&self) {
        let vw = self.video_w.max(1) as f32;
        let vh = self.video_h.max(1) as f32;
        let tw = self.target_w.max(1) as f32;
        let th = self.target_h.max(1) as f32;

        let video_aspect = vw / vh;
        let win_aspect = tw / th;
        let (sx, sy) = if win_aspect > video_aspect {
            (video_aspect / win_aspect, 1.0)
        } else {
            (1.0, win_aspect / video_aspect)
        };

        let video_u = VideoUniforms {
            rect: [sx, sy, 0.0, 0.0],
        };
        self.queue
            .write_buffer(&self.video_uniform_buf, 0, bytemuck::bytes_of(&video_u));

        let hud_u = HudUniforms {
            screen_size: [tw, th],
            _pad: [0.0, 0.0],
        };
        self.queue
            .write_buffer(&self.hud_uniform_buf, 0, bytemuck::bytes_of(&hud_u));
    }
}

/// Offscreen Vulkan/`wgpu` renderer used by `--benchmark` and automated headless QA verification.
pub struct HeadlessGpuRenderer {
    engine: WgpuVideoEngine,
    _target_tex: wgpu::Texture,
    target_view: wgpu::TextureView,
    pub adapter_report: GpuAdapterReport,
}

impl HeadlessGpuRenderer {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .or_else(|| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: true,
            }))
        })
        .ok_or_else(|| DexError::Render("no Vulkan adapter available".into()))?;

        let info = adapter.get_info();
        let adapter_report = GpuAdapterReport {
            name: info.name,
            backend: format!("{:?}", info.backend),
            device_type: format!("{:?}", info.device_type),
            driver: info.driver,
            driver_info: info.driver_info,
        };
        info!(
            "Headless Vulkan adapter: {} ({})",
            adapter_report.name, adapter_report.device_type
        );

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("dex-headless-device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_defaults(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
        .map_err(|e| DexError::Render(format!("Vulkan request_device failed: {e}")))?;

        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let target_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dex-offscreen-target"),
            size: wgpu::Extent3d {
                width: width.max(2),
                height: height.max(2),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target_view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let engine = WgpuVideoEngine::new(device, queue, format, width, height, true);

        Ok(Self {
            engine,
            _target_tex: target_tex,
            target_view,
            adapter_report,
        })
    }

    pub fn poll_wait(&self) {
        self.engine.device.poll(wgpu::Maintain::Wait);
    }
}

impl FrameRenderer for HeadlessGpuRenderer {
    type Frame = VideoFrame;

    fn render_frame(&mut self, frame: &Self::Frame, telemetry: &TelemetrySnapshot) -> Result<()> {
        self.engine.upload_frame(frame);
        self.engine
            .render_into_view(&self.target_view, telemetry, frame.backend, 1.0);
        self.engine.device.poll(wgpu::Maintain::Wait);
        Ok(())
    }

    fn resize(&mut self, width: u32, height: u32) {
        self.engine.set_target_size(width, height);
    }

    fn toggle_hud(&mut self) -> bool {
        self.engine.hud.visible = !self.engine.hud.visible;
        self.engine.hud.visible
    }
}

/// Save an NV12 [`VideoFrame`] directly to a lossless PNG file (`F8` screenshot capture).
pub fn save_nv12_screenshot_png(frame: &VideoFrame, path: &Path) -> Result<()> {
    let FrameStorage::Nv12 {
        y_plane,
        uv_plane,
        y_stride,
        uv_stride,
    } = &frame.storage
    else {
        return Err(DexError::Render(
            "screenshot capture currently requires an NV12 frame".into(),
        ));
    };

    let w = frame.width as usize;
    let h = frame.height as usize;
    let mut rgb = vec![0u8; w * h * 3];

    for row in 0..h {
        let y_row = &y_plane[row * (*y_stride as usize)..row * (*y_stride as usize) + w];
        let uv_row = &uv_plane[(row / 2) * (*uv_stride as usize)..];
        for col in 0..w {
            let y = (f32::from(y_row[col]) - 16.0) * 1.1643835;
            let u = f32::from(uv_row[(col / 2) * 2]) - 128.0;
            let v = f32::from(uv_row[(col / 2) * 2 + 1]) - 128.0;
            let base = (row * w + col) * 3;
            rgb[base] = (y + 1.792741 * v).clamp(0.0, 255.0) as u8;
            rgb[base + 1] = (y - 0.213249 * u - 0.532909 * v).clamp(0.0, 255.0) as u8;
            rgb[base + 2] = (y + 2.112402 * u).clamp(0.0, 255.0) as u8;
        }
    }

    let file = std::fs::File::create(path)?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| DexError::Render(format!("PNG header error: {e}")))?;
    writer
        .write_image_data(&rgb)
        .map_err(|e| DexError::Render(format!("PNG write error: {e}")))?;
    Ok(())
}

fn tex_layout_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn create_nv12_resources(
    device: &wgpu::Device,
    bgl: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    uniform_buf: &wgpu::Buffer,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::Texture, wgpu::BindGroup) {
    let w = width.max(2);
    let h = height.max(2);
    let y_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("dex-nv12-y"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let uv_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("dex-nv12-uv"),
        size: wgpu::Extent3d {
            width: w.div_ceil(2),
            height: h.div_ceil(2),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rg8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let y_view = y_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let uv_view = uv_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("dex-video-bg"),
        layout: bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&y_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&uv_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: uniform_buf.as_entire_binding(),
            },
        ],
    });
    (y_tex, uv_tex, bind_group)
}

/// Zero-copy `mmap` of a linear Linux DMA-BUF plane directly into `wgpu::Queue::write_texture`.
fn upload_dmabuf_plane(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    fd: std::os::fd::RawFd,
    offset: usize,
    stride: u32,
    width: u32,
    height: u32,
) {
    if fd < 0 || stride == 0 || width == 0 || height == 0 {
        return;
    }
    let map_len = offset.saturating_add((stride as usize).saturating_mul(height as usize));
    if map_len == 0 {
        return;
    }
    // SAFETY: `fd` is a valid exported DRM PRIME DMA-BUF file descriptor owned by `DmaBufOwner`
    // for the full duration of this function; `PROT_READ | MAP_SHARED` maps it read-only.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            map_len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            fd,
            0,
        )
    };
    if ptr == libc::MAP_FAILED || ptr.is_null() {
        return;
    }
    // SAFETY: `ptr` is a valid read-only mapping of `map_len` bytes, and `offset + stride*height <= map_len`.
    let bytes = unsafe {
        std::slice::from_raw_parts(
            (ptr as *const u8).add(offset),
            (stride as usize) * (height as usize),
        )
    };
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    // SAFETY: `ptr` and `map_len` match the successful `libc::mmap` call above.
    unsafe {
        libc::munmap(ptr, map_len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_vulkan_renders_nv12_and_hud() {
        if let Ok(mut renderer) = HeadlessGpuRenderer::new(640, 360) {
            let mut frame = VideoFrame::new_nv12(640, 360, HwAccelKind::Software);
            frame.fill_synthetic_nv12(1);
            let snap = TelemetrySnapshot {
                fps: 60.0,
                decode_avg_ms: 1.0,
                render_avg_ms: 0.8,
                e2e_avg_ms: 1.8,
                ..Default::default()
            };
            renderer.render_frame(&frame, &snap).unwrap();
        }
    }
}
