//! Ultra-light `wgpu` / Vulkan renderer with native Wayland (`xdg-shell`, fractional scaling,
//! pointer capture) & X11 fallback, GPU NV12->RGB BT.709 shader, zero-allocation performance HUD,
//! headless Vulkan benchmark path, and `F8` PNG screenshot capture.

pub mod gpu;
pub mod hud;
pub mod window;

pub use gpu::{
    probe_vulkan_adapter, save_nv12_screenshot_png, GpuAdapterReport, HeadlessGpuRenderer,
    WgpuVideoEngine,
};
pub use hud::{GlyphInstance, HudOverlay};
pub use window::{run_display_window, DexWindowConfig, WindowCallbacks};
