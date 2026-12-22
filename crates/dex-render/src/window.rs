//! Native Linux Wayland (`xdg-shell`, fractional scaling, pointer capture) + X11 window host
//! integrating `WgpuVideoEngine`, `DropOldestRing<VideoFrame>`, `InputTranslator`, and file drop.

use crate::gpu::{save_nv12_screenshot_png, WgpuVideoEngine};
use dex_core::protocol::scrcpy::ControlMessage;
use dex_core::{DexError, DropOldestRing, HwAccelKind, Result, TelemetryCollector};
use dex_input::{
    ClipboardSync, HostShortcut, InputTranslator, KeyTranslatorConfig, PointerState,
    TranslatedInput, ViewportRect,
};
use dex_media::{FramePool, VideoFrame};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{info, warn};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{Ime, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{CursorGrabMode, Fullscreen, Window, WindowAttributes, WindowId};

/// Window startup configuration.
#[derive(Debug, Clone)]
pub struct DexWindowConfig {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub fullscreen: bool,
    pub show_hud: bool,
    pub dynamic_resize: bool,
    pub key_config: KeyTranslatorConfig,
}

/// Callback hooks connecting the display window to control-plane actions (input, resize, file drop).
pub struct WindowCallbacks {
    pub on_control: Arc<dyn Fn(ControlMessage) + Send + Sync>,
    pub on_resize: Arc<dyn Fn(u32, u32, u32) + Send + Sync>,
    pub on_file_drop: Arc<dyn Fn(PathBuf) + Send + Sync>,
}

struct GpuSurfaceState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    engine: WgpuVideoEngine,
    scale_factor: f32,
}

struct DexWindowApp {
    cfg: DexWindowConfig,
    ring: Arc<DropOldestRing<VideoFrame>>,
    pool: Arc<FramePool>,
    telemetry: Arc<TelemetryCollector>,
    stop_flag: Arc<AtomicBool>,
    callbacks: WindowCallbacks,
    gpu: Option<GpuSurfaceState>,
    translator: InputTranslator,
    pointer: PointerState,
    clipboard: ClipboardSync,
    last_clipboard_poll: Instant,
    pending_resize: Option<(u32, u32, Instant)>,
    pointer_captured: bool,
    last_frame: Option<VideoFrame>,
    last_backend: HwAccelKind,
}

/// Launch the native Wayland/X11 `wgpu`/Vulkan display window on the calling thread.
pub fn run_display_window(
    cfg: DexWindowConfig,
    ring: Arc<DropOldestRing<VideoFrame>>,
    pool: Arc<FramePool>,
    telemetry: Arc<TelemetryCollector>,
    stop_flag: Arc<AtomicBool>,
    callbacks: WindowCallbacks,
) -> Result<()> {
    let event_loop = EventLoop::new()
        .map_err(|e| DexError::Render(format!("failed to create Wayland/X11 event loop: {e}")))?;
    event_loop.set_control_flow(ControlFlow::Poll);

    let mut app = DexWindowApp {
        translator: InputTranslator::new(cfg.key_config.clone()),
        cfg,
        ring,
        pool,
        telemetry,
        stop_flag,
        callbacks,
        gpu: None,
        pointer: PointerState::default(),
        clipboard: ClipboardSync::new(),
        last_clipboard_poll: Instant::now(),
        pending_resize: None,
        pointer_captured: false,
        last_frame: None,
        last_backend: HwAccelKind::Software,
    };

    event_loop
        .run_app(&mut app)
        .map_err(|e| DexError::Render(format!("window event loop error: {e}")))
}

impl ApplicationHandler for DexWindowApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        let attrs = WindowAttributes::default()
            .with_title(self.cfg.title.clone())
            .with_inner_size(LogicalSize::new(self.cfg.width, self.cfg.height));

        let Ok(window) = event_loop.create_window(attrs) else {
            warn!("Failed to create Wayland/X11 window");
            event_loop.exit();
            return;
        };
        window.set_ime_allowed(true);
        if self.cfg.fullscreen {
            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        }

        let window = Arc::new(window);
        let size = window.inner_size();
        let scale_factor = window.scale_factor() as f32;

        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
            ..Default::default()
        });
        let Ok(surface) = instance.create_surface(window.clone()) else {
            warn!("Failed to create wgpu surface");
            event_loop.exit();
            return;
        };

        let Some(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            }))
        else {
            warn!("No compatible GPU adapter found for window surface");
            event_loop.exit();
            return;
        };

        let Ok((device, queue)) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("dex-window-gpu"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_defaults(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        )) else {
            warn!("Failed to open GPU device");
            event_loop.exit();
            return;
        };

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .unwrap_or(caps.formats[0]);
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else if caps.present_modes.contains(&wgpu::PresentMode::Immediate) {
            wgpu::PresentMode::Immediate
        } else {
            wgpu::PresentMode::Fifo
        };

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 1,
        };
        surface.configure(&device, &config);

        info!(
            "Display window active: {} ({:?}, {:?}, scale={:.2})",
            adapter.get_info().name,
            adapter.get_info().backend,
            present_mode,
            scale_factor
        );

        let engine = WgpuVideoEngine::new(
            device,
            queue,
            format,
            config.width,
            config.height,
            self.cfg.show_hud,
        );
        self.gpu = Some(GpuSurfaceState {
            window,
            surface,
            config,
            engine,
            scale_factor,
        });
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if self.stop_flag.load(Ordering::Relaxed) {
            event_loop.exit();
            return;
        }

        match event {
            WindowEvent::CloseRequested => {
                self.stop_flag.store(true, Ordering::Relaxed);
                event_loop.exit();
            }
            WindowEvent::Resized(new_size) => {
                if let Some(ref mut gpu) = self.gpu {
                    if new_size.width > 0 && new_size.height > 0 {
                        gpu.config.width = new_size.width;
                        gpu.config.height = new_size.height;
                        gpu.surface.configure(&gpu.engine.device, &gpu.config);
                        gpu.engine.set_target_size(new_size.width, new_size.height);
                        if self.cfg.dynamic_resize {
                            self.pending_resize =
                                Some((new_size.width, new_size.height, Instant::now()));
                        }
                    }
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(ref mut gpu) = self.gpu {
                    gpu.scale_factor = scale_factor as f32;
                }
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.translator.set_modifiers(mods.state());
            }
            WindowEvent::KeyboardInput { event, .. } => {
                match self.translator.translate_key(
                    event.physical_key,
                    &event.logical_key,
                    event.state,
                    event.repeat,
                ) {
                    TranslatedInput::Shortcut(sc) => self.handle_shortcut(sc),
                    TranslatedInput::Messages(msgs) => {
                        for m in msgs {
                            (self.callbacks.on_control)(m);
                        }
                    }
                    TranslatedInput::None => {}
                }
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                if let TranslatedInput::Messages(msgs) = self.translator.translate_ime_commit(&text)
                {
                    for m in msgs {
                        (self.callbacks.on_control)(m);
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(vp) = self.current_viewport() {
                    let msg = self.pointer.on_cursor_moved(position.x, position.y, &vp);
                    (self.callbacks.on_control)(msg);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(vp) = self.current_viewport() {
                    if let Some(msg) = self.pointer.on_mouse_button(button, state, &vp) {
                        (self.callbacks.on_control)(msg);
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if let Some(vp) = self.current_viewport() {
                    let msg = self.pointer.on_scroll(delta, &vp);
                    (self.callbacks.on_control)(msg);
                }
            }
            WindowEvent::Touch(touch) => {
                if let Some(vp) = self.current_viewport() {
                    let msg = self.pointer.on_touch(touch, &vp);
                    (self.callbacks.on_control)(msg);
                }
            }
            WindowEvent::DroppedFile(path) => {
                info!("File dropped onto window: {}", path.display());
                (self.callbacks.on_file_drop)(path);
            }
            WindowEvent::RedrawRequested => {
                self.render_tick();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.stop_flag.load(Ordering::Relaxed) {
            event_loop.exit();
            return;
        }

        // Fire debounced Android virtual display resize 350ms after user finishes dragging window.
        if let Some((w, h, at)) = self.pending_resize {
            if at.elapsed() >= Duration::from_millis(350) {
                self.pending_resize = None;
                let dpi = self
                    .gpu
                    .as_ref()
                    .map(|g| (160.0 * g.scale_factor).round() as u32)
                    .unwrap_or(240)
                    .clamp(160, 480);
                (self.callbacks.on_resize)(w, h, dpi);
            }
        }

        // Poll host Linux clipboard every 250ms for bidirectional sync.
        if self.last_clipboard_poll.elapsed() >= Duration::from_millis(250) {
            self.last_clipboard_poll = Instant::now();
            if let Some(msg) = self.clipboard.poll_host_change(false) {
                (self.callbacks.on_control)(msg);
            }
        }

        if let Some(ref gpu) = self.gpu {
            gpu.window.request_redraw();
        }
    }
}

impl DexWindowApp {
    fn current_viewport(&self) -> Option<ViewportRect> {
        let gpu = self.gpu.as_ref()?;
        let (vw, vh) = gpu.engine.video_dimensions();
        Some(ViewportRect::fit_letterbox(
            gpu.config.width,
            gpu.config.height,
            vw,
            vh,
        ))
    }

    fn handle_shortcut(&mut self, shortcut: HostShortcut) {
        match shortcut {
            HostShortcut::ToggleHud => {
                if let Some(ref mut gpu) = self.gpu {
                    gpu.engine.hud.visible = !gpu.engine.hud.visible;
                    info!("Performance HUD visible={}", gpu.engine.hud.visible);
                }
            }
            HostShortcut::ToggleFullscreen => {
                if let Some(ref gpu) = self.gpu {
                    let next = if gpu.window.fullscreen().is_some() {
                        None
                    } else {
                        Some(Fullscreen::Borderless(None))
                    };
                    gpu.window.set_fullscreen(next);
                }
            }
            HostShortcut::FitWindowOneToOne => {
                if let Some(ref gpu) = self.gpu {
                    let (vw, vh) = gpu.engine.video_dimensions();
                    let _ = gpu.window.request_inner_size(LogicalSize::new(vw, vh));
                }
            }
            HostShortcut::TogglePointerCapture => {
                if let Some(ref gpu) = self.gpu {
                    self.pointer_captured = !self.pointer_captured;
                    let mode = if self.pointer_captured {
                        CursorGrabMode::Locked
                    } else {
                        CursorGrabMode::None
                    };
                    if gpu.window.set_cursor_grab(mode).is_err() && self.pointer_captured {
                        let _ = gpu.window.set_cursor_grab(CursorGrabMode::Confined);
                    }
                    gpu.window.set_cursor_visible(!self.pointer_captured);
                }
            }
            HostShortcut::CaptureScreenshot => {
                if let Some(ref frame) = self.last_frame {
                    let ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let path = PathBuf::from(format!("dx-manager-capture-{ts}.png"));
                    match save_nv12_screenshot_png(frame, &path) {
                        Ok(()) => info!("Saved screenshot to {}", path.display()),
                        Err(e) => warn!("Screenshot failed: {e}"),
                    }
                }
            }
            HostShortcut::ScreenOff => {
                (self.callbacks.on_control)(ControlMessage::SetDisplayPower { on: false });
            }
            HostShortcut::ScreenOn => {
                (self.callbacks.on_control)(ControlMessage::SetDisplayPower { on: true });
            }
        }
    }

    fn render_tick(&mut self) {
        let Some(ref mut gpu) = self.gpu else {
            return;
        };

        let pool = self.pool.clone();
        let (maybe_frame, dropped) = self
            .ring
            .pop_latest_with_recycle(|stale| pool.recycle(stale));
        if dropped > 0 {
            self.telemetry.add_dropped_frames(dropped);
        }

        let t0 = Instant::now();
        let mut frame_decoded_at = None;
        if let Some(new_frame) = maybe_frame {
            gpu.engine.upload_frame(&new_frame);
            self.last_backend = new_frame.backend;
            frame_decoded_at = Some(new_frame.decoded_at);
            if let Some(prev) = self.last_frame.replace(new_frame) {
                self.pool.recycle(prev);
            }
        }

        let output = match gpu.surface.get_current_texture() {
            Ok(tex) => tex,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                gpu.surface.configure(&gpu.engine.device, &gpu.config);
                return;
            }
            Err(_) => return,
        };

        let view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let snap = self.telemetry.snapshot();
        gpu.engine
            .render_into_view(&view, &snap, self.last_backend, gpu.scale_factor);
        output.present();

        if let Some(decoded_at) = frame_decoded_at {
            let render_us = t0.elapsed().as_micros() as u64;
            let e2e_us = decoded_at.elapsed().as_micros() as u64;
            self.telemetry.record_render_us(render_us, e2e_us);
        }
    }
}
