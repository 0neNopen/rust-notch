use std::collections::{HashMap, VecDeque};
use std::mem::ManuallyDrop;

use windows::core::{w, IUnknown, Interface, Result, BOOL, HRESULT, PCWSTR};
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_BEZIER_SEGMENT, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1, ID2D1Geometry,
    ID2D1PathGeometry, ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_ANTIALIAS_MODE_ALIASED,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_CUSTOM, D2D1_DASH_STYLE_SOLID,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LAYER_OPTIONS1_NONE,
    D2D1_LAYER_PARAMETERS1, D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES1,
    D2D1_STROKE_TRANSFORM_TYPE_NORMAL, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_9_1, D3D_FEATURE_LEVEL_9_3,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat,
    IDWriteTypography, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE,
    DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_REGULAR,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_RANGE, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIAdapter, IDXGIDevice, IDXGIFactory2, IDXGISurface, IDXGISwapChain1,
    DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};

use crate::config::{MAX_SCALE, MIN_SCALE};
use crate::core::state::{NotchPhase, NotchState};
use crate::ui::geometry::NotchOutline;
use crate::ui::layout::{HitTarget, LayoutItem, LayoutRole, LayoutSnapshot, RectDip};
use crate::ui::theme::{ColorRgba, Theme};

/// Default maximum number of cached icon / album-art bitmaps kept in GPU memory.
pub const ICON_CACHE_CAPACITY: usize = 64;

/// Maximum combined GPU + retained CPU backup byte budget for cached bitmaps (8 MiB).
pub const MAX_CACHE_TOTAL_BYTES: usize = 8 * 1024 * 1024;

/// Maximum allowed width or height in pixels for a single uploaded bitmap.
pub const MAX_SINGLE_BITMAP_DIM: u32 = 1024;

/// Maximum allowed byte size for a single uploaded BGRA8 bitmap (4 MiB = 1024x1024x4).
pub const MAX_SINGLE_BITMAP_BYTES: usize = 4 * 1024 * 1024;

/// Maximum per-bitmap CPU backup size retained for automatic restoration after device loss.
const MAX_RETAINED_BITMAP_BYTES: usize = 512 * 1024;

/// Cubic Bezier constant approximating a circular quarter-arc (`4 * (sqrt(2) - 1) / 3`).
const KAPPA: f32 = 0.552_284_8;

/// Direct2D error indicating the device context target must be recreated.
const D2DERR_RECREATE_TARGET: HRESULT = HRESULT(0x8899_000Cu32 as i32);

/// Constructs a `windows_numerics::Vector2` without adding a direct `windows-numerics` dep.
macro_rules! pt {
    ($p:expr) => {{
        let (x, y) = $p;
        let mut v = D2D1_ELLIPSE::default().point;
        v.X = x;
        v.Y = y;
        v
    }};
}

/// Constructs an identity `windows_numerics::Matrix3x2` without adding a direct `windows-numerics` dep.
macro_rules! identity_matrix {
    () => {{
        let mut m = D2D1_LAYER_PARAMETERS1::default().maskTransform;
        m.M11 = 1.0;
        m.M22 = 1.0;
        m
    }};
}

const BASE_DPI: f32 = 96.0;

/// Tracks least-recently-used ordering and byte usage for uploaded icon and album-art bitmaps.
#[derive(Debug, Clone)]
pub struct IconCacheTracker {
    capacity: usize,
    max_bytes: usize,
    total_bytes: usize,
    sizes: HashMap<String, usize>,
    order: VecDeque<String>,
}

impl IconCacheTracker {
    pub fn new(capacity: usize) -> Self {
        Self::with_byte_budget(capacity, usize::MAX)
    }

    pub fn with_byte_budget(capacity: usize, max_bytes: usize) -> Self {
        Self {
            capacity,
            max_bytes,
            total_bytes: 0,
            sizes: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Marks `key` as most-recently used without changing its recorded byte size,
    /// returning any keys evicted to enforce capacity or byte limits.
    pub fn touch(&mut self, key: &str) -> Vec<String> {
        let bytes = self.sizes.get(key).copied().unwrap_or(0);
        self.record(key, bytes)
    }

    /// Inserts or updates `key` with accounted size `bytes`, promotes it to most-recently used,
    /// and returns any keys evicted to enforce `capacity` and `max_bytes`.
    pub fn record(&mut self, key: &str, bytes: usize) -> Vec<String> {
        if self.capacity == 0 || bytes > self.max_bytes {
            return Vec::new();
        }
        if let Some(prev_bytes) = self.sizes.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev_bytes);
            if let Some(pos) = self.order.iter().position(|k| k == key) {
                self.order.remove(pos);
            }
        }
        let owned = key.to_string();
        self.order.push_back(owned.clone());
        self.sizes.insert(owned, bytes);
        self.total_bytes = self.total_bytes.saturating_add(bytes);

        let mut evicted = Vec::new();
        while self.order.len() > self.capacity || self.total_bytes > self.max_bytes {
            if let Some(oldest) = self.order.pop_front() {
                if let Some(old_bytes) = self.sizes.remove(&oldest) {
                    self.total_bytes = self.total_bytes.saturating_sub(old_bytes);
                }
                evicted.push(oldest);
            }
        }
        evicted
    }

    /// Removes `key` from tracking and releases its accounted byte usage.
    pub fn remove(&mut self, key: &str) -> bool {
        let Some(prev_bytes) = self.sizes.remove(key) else {
            return false;
        };
        self.total_bytes = self.total_bytes.saturating_sub(prev_bytes);
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        true
    }

    pub fn contains(&self, key: &str) -> bool {
        self.sizes.contains_key(key)
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }
}

/// Validates uploaded BGRA8 bitmap dimensions and buffer size against safety caps.
/// Returns the exact byte length (`width * height * 4`) when valid.
pub fn validate_bitmap_upload(width: u32, height: u32, byte_len: usize) -> Option<usize> {
    if width == 0 || height == 0 || width > MAX_SINGLE_BITMAP_DIM || height > MAX_SINGLE_BITMAP_DIM
    {
        return None;
    }
    let expected = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4))? as usize;
    if expected > MAX_SINGLE_BITMAP_BYTES || byte_len < expected {
        return None;
    }
    Some(expected)
}

/// Pure vertex description of the concave top-edge notch silhouette in logical DIPs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotchPathSpec {
    pub left_ear_start: (f32, f32),
    pub left_ear_cp1: (f32, f32),
    pub left_ear_cp2: (f32, f32),
    pub left_ear_end: (f32, f32),
    pub bottom_left_start: (f32, f32),
    pub bottom_left_end: (f32, f32),
    pub bottom_right_start: (f32, f32),
    pub bottom_right_end: (f32, f32),
    pub right_ear_start: (f32, f32),
    pub right_ear_cp1: (f32, f32),
    pub right_ear_cp2: (f32, f32),
    pub right_ear_end: (f32, f32),
    pub ear_radius: f32,
    pub bottom_radius: f32,
}

/// Computes the exact concave top-edge Bezier silhouette points from a `NotchOutline`.
pub fn build_notch_path_spec(outline: &NotchOutline) -> NotchPathSpec {
    let body_left = outline.body_left;
    let body_right = outline.body_right.max(body_left);
    let body_h = outline.body_height.max(0.0);
    let ear = outline.ear_radius.max(0.0).min(body_h);
    let bottom_r = outline
        .bottom_radius
        .max(0.0)
        .min((body_h - ear).max(0.0))
        .min((body_right - body_left) * 0.5);
    let ear_inset = ear * (1.0 - KAPPA);

    NotchPathSpec {
        left_ear_start: (body_left - ear, 0.0),
        left_ear_cp1: (body_left - ear_inset, 0.0),
        left_ear_cp2: (body_left, ear_inset),
        left_ear_end: (body_left, ear),
        bottom_left_start: (body_left, body_h - bottom_r),
        bottom_left_end: (body_left + bottom_r, body_h),
        bottom_right_start: (body_right - bottom_r, body_h),
        bottom_right_end: (body_right, body_h - bottom_r),
        right_ear_start: (body_right, ear),
        right_ear_cp1: (body_right, ear_inset),
        right_ear_cp2: (body_right + ear_inset, 0.0),
        right_ear_end: (body_right + ear, 0.0),
        ear_radius: ear,
        bottom_radius: bottom_r,
    }
}

/// Converts a straight (unpremultiplied) sRGB `ColorRgba` directly into `D2D1_COLOR_F`.
pub fn to_d2d_color(color: ColorRgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: color.r,
        g: color.g,
        b: color.b,
        a: color.a,
    }
}

/// Converts `ColorRgba` to `D2D1_COLOR_F` with alpha scaled by `alpha_scale` (clamped to `0..=1`,
/// treating non-finite values as `1.0`). RGB channels remain straight and unpremultiplied.
pub fn to_d2d_color_with_alpha(color: ColorRgba, alpha_scale: f32) -> D2D1_COLOR_F {
    let factor = if alpha_scale.is_finite() {
        alpha_scale.clamp(0.0, 1.0)
    } else {
        1.0
    };
    D2D1_COLOR_F {
        r: color.r,
        g: color.g,
        b: color.b,
        a: (color.a * factor).clamp(0.0, 1.0),
    }
}

/// Returns `true` for DXGI/Direct2D errors that require recreating GPU resources.
pub fn is_device_lost_hr(hr: HRESULT) -> bool {
    hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET || hr == D2DERR_RECREATE_TARGET
}

struct CachedBitmap {
    width: u32,
    height: u32,
    pixels: Option<Vec<u8>>,
    bitmap: Option<ID2D1Bitmap1>,
}

struct BitmapCache {
    tracker: IconCacheTracker,
    entries: HashMap<String, CachedBitmap>,
}

impl BitmapCache {
    fn new(capacity: usize, max_bytes: usize) -> Self {
        Self {
            tracker: IconCacheTracker::with_byte_budget(capacity, max_bytes),
            entries: HashMap::new(),
        }
    }

    fn insert(
        &mut self,
        ctx: &ID2D1DeviceContext,
        key: &str,
        width: u32,
        height: u32,
        bgra_premul: &[u8],
    ) {
        if key.is_empty() {
            return;
        }
        let Some(expected_usize) = validate_bitmap_upload(width, height, bgra_premul.len()) else {
            return;
        };
        let cpu_bytes = if expected_usize <= MAX_RETAINED_BITMAP_BYTES {
            expected_usize
        } else {
            0
        };
        let entry_bytes = expected_usize.saturating_add(cpu_bytes);
        if entry_bytes > self.tracker.max_bytes() {
            return;
        }
        let slice = &bgra_premul[..expected_usize];
        let bitmap = match create_bgra_bitmap(ctx, width, height, slice) {
            Ok(bmp) => Some(bmp),
            Err(err) => {
                tracing::warn!(key, width, height, ?err, "failed to upload Direct2D bitmap");
                return;
            }
        };

        let pixels = if cpu_bytes > 0 {
            Some(slice.to_vec())
        } else {
            None
        };

        let evicted = self.tracker.record(key, entry_bytes);
        for old_key in evicted {
            self.entries.remove(&old_key);
        }
        self.entries.insert(
            key.to_string(),
            CachedBitmap {
                width,
                height,
                pixels,
                bitmap,
            },
        );
    }

    fn get_and_touch(&mut self, key: &str) -> Option<&ID2D1Bitmap1> {
        if key.is_empty() || !self.entries.contains_key(key) {
            return None;
        }
        let _ = self.tracker.touch(key);
        self.entries.get(key).and_then(|e| e.bitmap.as_ref())
    }

    fn remove(&mut self, key: &str) -> bool {
        if key.is_empty() {
            return false;
        }
        let removed_entry = self.entries.remove(key).is_some();
        let removed_tracked = self.tracker.remove(key);
        removed_entry || removed_tracked
    }

    fn clear_gpu_handles(&mut self) {
        let mut drop_keys = Vec::new();
        for (key, entry) in self.entries.iter_mut() {
            entry.bitmap = None;
            if entry.pixels.is_none() {
                drop_keys.push(key.clone());
            }
        }
        for key in drop_keys {
            self.entries.remove(&key);
            self.tracker.remove(&key);
        }
    }

    fn reupload_retained(&mut self, ctx: &ID2D1DeviceContext) {
        let mut failed_keys = Vec::new();
        for (key, entry) in self.entries.iter_mut() {
            if let Some(pixels) = entry.pixels.as_deref() {
                match create_bgra_bitmap(ctx, entry.width, entry.height, pixels) {
                    Ok(bmp) => entry.bitmap = Some(bmp),
                    Err(err) => {
                        tracing::warn!(
                            key,
                            ?err,
                            "failed to restore cached bitmap after device reset"
                        );
                        entry.bitmap = None;
                        failed_keys.push(key.clone());
                    }
                }
            } else {
                failed_keys.push(key.clone());
            }
        }
        for key in failed_keys {
            self.entries.remove(&key);
            self.tracker.remove(&key);
        }
    }
}

struct TextFormats {
    scale_bits: u32,
    compact_left: IDWriteTextFormat,
    compact_right: IDWriteTextFormat,
    tab_active: IDWriteTextFormat,
    tab_inactive: IDWriteTextFormat,
    header_button: IDWriteTextFormat,
    header_status: IDWriteTextFormat,
    drop_title: IDWriteTextFormat,
    drop_detail: IDWriteTextFormat,
    card_title: IDWriteTextFormat,
    card_detail: IDWriteTextFormat,
    media_title: IDWriteTextFormat,
    media_detail: IDWriteTextFormat,
    stats_clock: IDWriteTextFormat,
    stats_battery: IDWriteTextFormat,
    stats_label: IDWriteTextFormat,
    stats_value: IDWriteTextFormat,
    stats_detail: IDWriteTextFormat,
}

impl TextFormats {
    fn new(dwrite: &IDWriteFactory, family: PCWSTR, scale: f32) -> Result<Self> {
        let s = sanitize_scale(scale);
        let mk = |size: f32, weight: DWRITE_FONT_WEIGHT, align, palign| {
            create_text_format(dwrite, family, size * s, weight, align, palign)
        };
        Ok(Self {
            scale_bits: s.to_bits(),
            compact_left: mk(
                11.5,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?,
            compact_right: mk(
                11.5,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?,
            tab_active: mk(
                11.5,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?,
            tab_inactive: mk(
                11.5,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?,
            header_button: mk(
                11.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?,
            header_status: mk(
                11.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?,
            drop_title: mk(
                12.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?,
            drop_detail: mk(
                10.5,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?,
            card_title: mk(
                11.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            )?,
            card_detail: mk(
                9.5,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            )?,
            media_title: mk(
                13.5,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            )?,
            media_detail: mk(
                11.0,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            )?,
            stats_clock: mk(
                20.0,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            )?,
            stats_battery: mk(
                15.0,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            )?,
            stats_label: mk(
                11.0,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            )?,
            stats_value: mk(
                11.0,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            )?,
            stats_detail: mk(
                10.5,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
            )?,
        })
    }
}

/// GPU/DirectComposition resources ordered so dependent COM interfaces drop before parents.
struct GpuResources {
    brush: ID2D1SolidColorBrush,
    dashed_stroke: ID2D1StrokeStyle,
    round_stroke: ID2D1StrokeStyle,
    target_bitmap: Option<ID2D1Bitmap1>,
    d2d_context: ID2D1DeviceContext,
    _d2d_device: ID2D1Device,
    _dcomp_visual: IDCompositionVisual,
    _dcomp_target: IDCompositionTarget,
    dcomp_device: IDCompositionDevice,
    swap_chain: IDXGISwapChain1,
    _dxgi_device: IDXGIDevice,
    _d3d_device: ID3D11Device,
}

/// Direct3D11 + Direct2D + DirectWrite + DirectComposition renderer for `rust-notch`.
pub struct Renderer {
    hwnd: HWND,
    width_px: u32,
    height_px: u32,
    dpi_scale: f32,
    hovered: Option<HitTarget>,
    d2d_factory: ID2D1Factory1,
    dwrite_factory: IDWriteFactory,
    tabular_typography: IDWriteTypography,
    font_family_utf16: Vec<u16>,
    text_formats: TextFormats,
    bitmap_cache: BitmapCache,
    gpu: Option<GpuResources>,
}

impl Renderer {
    /// Initializes D3D11, Direct2D, DirectWrite, and a premultiplied DirectComposition
    /// swap chain bound to `hwnd`. Does not call `Present` or `Commit`.
    pub fn new(hwnd: HWND, width_px: u32, height_px: u32, dpi_scale: f32) -> Result<Self> {
        let safe_w = width_px.max(1);
        let safe_h = height_px.max(1);
        let safe_dpi = sanitize_dpi(dpi_scale);

        let d2d_factory: ID2D1Factory1 =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite_factory: IDWriteFactory =
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let tabular_typography = create_tabular_typography(&dwrite_factory)?;
        let font_family_utf16 = resolve_font_family_utf16(&dwrite_factory);
        let text_formats =
            TextFormats::new(&dwrite_factory, PCWSTR(font_family_utf16.as_ptr()), 1.0)?;

        let gpu = create_gpu_resources(hwnd, &d2d_factory, safe_w, safe_h, safe_dpi)?;

        Ok(Self {
            hwnd,
            width_px: safe_w,
            height_px: safe_h,
            dpi_scale: safe_dpi,
            hovered: None,
            d2d_factory,
            dwrite_factory,
            tabular_typography,
            font_family_utf16,
            text_formats,
            bitmap_cache: BitmapCache::new(ICON_CACHE_CAPACITY, MAX_CACHE_TOTAL_BYTES),
            gpu: Some(gpu),
        })
    }

    /// Resizes the DirectComposition swap chain backbuffer and updates the Direct2D DPI.
    /// Does not call `Present` or `Commit`.
    pub fn resize(&mut self, width_px: u32, height_px: u32, dpi_scale: f32) -> Result<()> {
        let safe_w = width_px.max(1);
        let safe_h = height_px.max(1);
        let safe_dpi = sanitize_dpi(dpi_scale);

        let size_changed = safe_w != self.width_px || safe_h != self.height_px;
        let dpi_changed = (safe_dpi - self.dpi_scale).abs() > f32::EPSILON;

        if self.gpu.is_none() {
            self.width_px = safe_w;
            self.height_px = safe_h;
            self.dpi_scale = safe_dpi;
            return self.recreate_gpu_resources();
        }

        let needs_target =
            size_changed || self.gpu.as_ref().is_some_and(|g| g.target_bitmap.is_none());
        if !needs_target && !dpi_changed {
            return Ok(());
        }

        if needs_target {
            let result = {
                let gpu = self.gpu.as_mut().expect("gpu checked above");
                // Release all backbuffer references before calling ResizeBuffers.
                unsafe {
                    gpu.d2d_context.SetTarget(None);
                }
                gpu.target_bitmap = None;

                unsafe {
                    gpu.swap_chain.ResizeBuffers(
                        2,
                        safe_w,
                        safe_h,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_SWAP_CHAIN_FLAG(0),
                    )
                }
                .and_then(|()| create_target_bitmap(&gpu.swap_chain, &gpu.d2d_context, safe_dpi))
                .map(|target| {
                    unsafe {
                        gpu.d2d_context.SetTarget(&target);
                    }
                    gpu.target_bitmap = Some(target);
                })
            };

            if let Err(err) = result {
                if is_device_lost_hr(err.code()) {
                    self.width_px = safe_w;
                    self.height_px = safe_h;
                    self.dpi_scale = safe_dpi;
                    return self.recreate_gpu_resources();
                }
                // Keep previous committed dimensions so retrying with the same size re-runs resize.
                return Err(err);
            }
        }

        self.width_px = safe_w;
        self.height_px = safe_h;
        self.dpi_scale = safe_dpi;
        if let Some(gpu) = self.gpu.as_ref() {
            unsafe {
                gpu.d2d_context
                    .SetDpi(BASE_DPI * safe_dpi, BASE_DPI * safe_dpi);
            }
        }
        Ok(())
    }

    /// Updates the currently hovered hit target for restrained hover feedback.
    pub fn set_hovered(&mut self, hovered: Option<HitTarget>) {
        self.hovered = hovered;
    }

    /// Uploads a premultiplied BGRA bitmap into the LRU-capped icon/album-art cache.
    ///
    /// Shelf card icons are looked up by `entry.path.to_string_lossy()`.
    /// Media album artwork is looked up by `media.thumbnail_key`.
    pub fn upload_rgba_bitmap(&mut self, key: &str, width: u32, height: u32, bgra_premul: &[u8]) {
        let Some(gpu) = self.gpu.as_ref() else {
            return;
        };
        self.bitmap_cache
            .insert(&gpu.d2d_context, key, width, height, bgra_premul);
    }

    /// Removes a cached icon or album-art bitmap and releases its tracked bytes.
    pub fn remove_bitmap(&mut self, key: &str) {
        self.bitmap_cache.remove(key);
    }

    /// Renders a single frame, calling `Present(1, 0)` and `dcomp_device.Commit()`.
    /// Automatically recreates D3D11/D2D1/SwapChain/DirectComposition resources on device loss.
    pub fn render(
        &mut self,
        state: &NotchState,
        outline: &NotchOutline,
        layout: &LayoutSnapshot,
    ) -> Result<()> {
        let scale = sanitize_scale(state.config().scale);
        if self.text_formats.scale_bits != scale.to_bits() {
            self.text_formats = TextFormats::new(
                &self.dwrite_factory,
                PCWSTR(self.font_family_utf16.as_ptr()),
                scale,
            )?;
        }

        if self.gpu.is_none() {
            self.recreate_gpu_resources()?;
        } else if self.gpu.as_ref().is_some_and(|g| g.target_bitmap.is_none()) {
            self.ensure_target_bitmap()?;
        }

        match self.render_once(state, outline, layout, scale) {
            Ok(()) => Ok(()),
            Err(err) if is_device_lost_hr(err.code()) => {
                tracing::warn!(hr = ?err.code(), "GPU device lost; recreating renderer resources");
                self.recreate_gpu_resources()?;
                self.render_once(state, outline, layout, scale)
            }
            Err(err) => Err(err),
        }
    }

    fn ensure_target_bitmap(&mut self) -> Result<()> {
        let Some(gpu) = self.gpu.as_mut() else {
            return self.recreate_gpu_resources();
        };
        let target = match create_target_bitmap(&gpu.swap_chain, &gpu.d2d_context, self.dpi_scale) {
            Ok(bmp) => bmp,
            Err(err) if is_device_lost_hr(err.code()) => {
                return self.recreate_gpu_resources();
            }
            Err(err) => return Err(err),
        };
        unsafe {
            gpu.d2d_context.SetTarget(&target);
            gpu.d2d_context
                .SetDpi(BASE_DPI * self.dpi_scale, BASE_DPI * self.dpi_scale);
        }
        gpu.target_bitmap = Some(target);
        Ok(())
    }

    fn recreate_gpu_resources(&mut self) -> Result<()> {
        // Drop old GPU handles and cached D2D bitmaps before building a fresh device.
        self.bitmap_cache.clear_gpu_handles();
        self.gpu = None;

        let gpu = create_gpu_resources(
            self.hwnd,
            &self.d2d_factory,
            self.width_px,
            self.height_px,
            self.dpi_scale,
        )?;
        self.bitmap_cache.reupload_retained(&gpu.d2d_context);
        self.gpu = Some(gpu);
        Ok(())
    }

    fn render_once(
        &mut self,
        state: &NotchState,
        outline: &NotchOutline,
        layout: &LayoutSnapshot,
        scale: f32,
    ) -> Result<()> {
        let Some(gpu) = self.gpu.as_ref() else {
            return Err(windows::core::Error::from_hresult(D2DERR_RECREATE_TARGET));
        };
        let ctx = &gpu.d2d_context;

        unsafe {
            ctx.BeginDraw();
            ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }

        let draw_result = if state.phase() != NotchPhase::Hidden
            && outline.body_height > 0.0
            && outline.body_right > outline.body_left
        {
            draw_notch_scene(
                &self.d2d_factory,
                &self.dwrite_factory,
                &self.tabular_typography,
                &self.text_formats,
                gpu,
                &mut self.bitmap_cache,
                state,
                outline,
                layout,
                self.hovered,
                scale,
                self.dpi_scale,
            )
        } else {
            Ok(())
        };

        let end_result = unsafe { ctx.EndDraw(None, None) };
        draw_result?;
        end_result?;

        unsafe {
            gpu.swap_chain.Present(1, DXGI_PRESENT(0)).ok()?;
            gpu.dcomp_device.Commit()?;
        }
        Ok(())
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // Ensure GPU bitmaps are released before `GpuResources` drops the D2D context/device.
        self.bitmap_cache.clear_gpu_handles();
        self.gpu = None;
    }
}

fn create_gpu_resources(
    hwnd: HWND,
    d2d_factory: &ID2D1Factory1,
    width_px: u32,
    height_px: u32,
    dpi_scale: f32,
) -> Result<GpuResources> {
    let d3d_device = create_d3d11_device()?;
    let dxgi_device: IDXGIDevice = d3d_device.cast()?;
    let dxgi_adapter: IDXGIAdapter = unsafe { dxgi_device.GetAdapter()? };
    let dxgi_factory: IDXGIFactory2 = unsafe { dxgi_adapter.GetParent()? };

    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: width_px,
        Height: height_px,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        Stereo: BOOL(0),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
        AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
        Flags: 0,
    };
    let swap_chain =
        unsafe { dxgi_factory.CreateSwapChainForComposition(&d3d_device, &desc, None)? };

    let dcomp_device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device)? };
    let dcomp_target = unsafe { dcomp_device.CreateTargetForHwnd(hwnd, true)? };
    let dcomp_visual = unsafe { dcomp_device.CreateVisual()? };
    unsafe {
        dcomp_visual.SetContent(&swap_chain)?;
        dcomp_target.SetRoot(&dcomp_visual)?;
    }

    let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device)? };
    let d2d_context = unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
    let target_bitmap = create_target_bitmap(&swap_chain, &d2d_context, dpi_scale)?;
    unsafe {
        d2d_context.SetTarget(&target_bitmap);
        d2d_context.SetDpi(BASE_DPI * dpi_scale, BASE_DPI * dpi_scale);
        d2d_context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        d2d_context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    }

    let brush =
        unsafe { d2d_context.CreateSolidColorBrush(&to_d2d_color(Theme::TEXT_PRIMARY), None)? };
    let dashed_props = D2D1_STROKE_STYLE_PROPERTIES1 {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 1.0,
        dashStyle: D2D1_DASH_STYLE_CUSTOM,
        dashOffset: 0.0,
        transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
    };
    let dashed_stroke: ID2D1StrokeStyle =
        unsafe { d2d_factory.CreateStrokeStyle(&dashed_props, Some(&[4.0, 3.0]))? }.into();
    let round_props = D2D1_STROKE_STYLE_PROPERTIES1 {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 1.0,
        dashStyle: D2D1_DASH_STYLE_SOLID,
        dashOffset: 0.0,
        transformType: D2D1_STROKE_TRANSFORM_TYPE_NORMAL,
    };
    let round_stroke: ID2D1StrokeStyle =
        unsafe { d2d_factory.CreateStrokeStyle(&round_props, None)? }.into();

    Ok(GpuResources {
        brush,
        dashed_stroke,
        round_stroke,
        target_bitmap: Some(target_bitmap),
        d2d_context,
        _d2d_device: d2d_device,
        _dcomp_visual: dcomp_visual,
        _dcomp_target: dcomp_target,
        dcomp_device,
        swap_chain,
        _dxgi_device: dxgi_device,
        _d3d_device: d3d_device,
    })
}

fn create_d3d11_device() -> Result<ID3D11Device> {
    let feature_levels = [
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
        D3D_FEATURE_LEVEL_9_3,
        D3D_FEATURE_LEVEL_9_1,
    ];
    let mut device: Option<ID3D11Device> = None;
    let hw_result = unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    };
    if hw_result.is_ok() {
        if let Some(dev) = device {
            return Ok(dev);
        }
    }

    let mut warp_device: Option<ID3D11Device> = None;
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut warp_device),
            None,
            None,
        )?;
    }
    warp_device.ok_or_else(|| windows::core::Error::from_hresult(HRESULT(0x8000_4005u32 as i32)))
}

fn create_target_bitmap(
    swap_chain: &IDXGISwapChain1,
    d2d_context: &ID2D1DeviceContext,
    dpi_scale: f32,
) -> Result<ID2D1Bitmap1> {
    let surface: IDXGISurface = unsafe { swap_chain.GetBuffer(0)? };
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: BASE_DPI * dpi_scale,
        dpiY: BASE_DPI * dpi_scale,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        ..Default::default()
    };
    unsafe { d2d_context.CreateBitmapFromDxgiSurface(&surface, Some(&props)) }
}

fn create_bgra_bitmap(
    ctx: &ID2D1DeviceContext,
    width: u32,
    height: u32,
    bgra_premul: &[u8],
) -> Result<ID2D1Bitmap1> {
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: BASE_DPI,
        dpiY: BASE_DPI,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        ..Default::default()
    };
    unsafe {
        ctx.CreateBitmap(
            D2D_SIZE_U { width, height },
            Some(bgra_premul.as_ptr().cast()),
            width * 4,
            &props,
        )
    }
}

fn create_tabular_typography(dwrite: &IDWriteFactory) -> Result<IDWriteTypography> {
    let typography = unsafe { dwrite.CreateTypography()? };
    unsafe {
        typography.AddFontFeature(DWRITE_FONT_FEATURE {
            nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
            parameter: 1,
        })?;
    }
    Ok(typography)
}

fn resolve_font_family_utf16(dwrite: &IDWriteFactory) -> Vec<u16> {
    let primary = to_wide_null(Theme::FONT_FAMILY_PRIMARY);
    let mut collection: Option<IDWriteFontCollection> = None;
    let has_primary = unsafe { dwrite.GetSystemFontCollection(&mut collection, false) }.is_ok()
        && collection.is_some_and(|col| {
            let mut idx = 0u32;
            let mut exists = BOOL(0);
            unsafe { col.FindFamilyName(PCWSTR(primary.as_ptr()), &mut idx, &mut exists) }.is_ok()
                && exists.as_bool()
        });
    if has_primary {
        primary
    } else {
        to_wide_null(Theme::FONT_FAMILY_FALLBACK)
    }
}

fn create_text_format(
    dwrite: &IDWriteFactory,
    family: PCWSTR,
    size_dip: f32,
    weight: DWRITE_FONT_WEIGHT,
    text_align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
    paragraph_align: windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT,
) -> Result<IDWriteTextFormat> {
    let format = unsafe {
        dwrite.CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size_dip.max(6.0),
            w!(""),
        )?
    };
    unsafe {
        format.SetTextAlignment(text_align)?;
        format.SetParagraphAlignment(paragraph_align)?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let sign = dwrite.CreateEllipsisTrimmingSign(&format)?;
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        format.SetTrimming(&trimming, Some(&sign))?;
    }
    Ok(format)
}

#[allow(clippy::too_many_arguments)]
fn draw_notch_scene(
    d2d_factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    tabular: &IDWriteTypography,
    formats: &TextFormats,
    gpu: &GpuResources,
    bitmaps: &mut BitmapCache,
    state: &NotchState,
    outline: &NotchOutline,
    layout: &LayoutSnapshot,
    hovered: Option<HitTarget>,
    scale: f32,
    dpi_scale: f32,
) -> Result<()> {
    let ctx = &gpu.d2d_context;
    let brush = &gpu.brush;
    let spec = build_notch_path_spec(outline);
    let fill_geom = create_notch_geometry(d2d_factory, &spec, true)?;
    let stroke_geom = create_notch_geometry(d2d_factory, &spec, false)?;
    let hairline_dip = Theme::HAIRLINE_WIDTH / dpi_scale.max(1.0);

    // Paint seamless obsidian silhouette flush at y = 0.
    unsafe {
        brush.SetColor(&to_d2d_color_with_alpha(
            Theme::BG_OBSIDIAN,
            state.config().opacity,
        ));
        ctx.FillGeometry(&fill_geom, brush, None);
    }

    let mask_geom: ID2D1Geometry = fill_geom.cast()?;
    let layer_params = D2D1_LAYER_PARAMETERS1 {
        contentBounds: D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: outline.canvas_w.max(1.0),
            bottom: outline.body_height.max(1.0),
        },
        geometricMask: ManuallyDrop::new(Some(mask_geom)),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: identity_matrix!(),
        opacity: 1.0,
        opacityBrush: ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
    };

    unsafe {
        ctx.PushLayer(&layer_params, None);
    }

    let inner_result = draw_notch_contents(
        d2d_factory,
        dwrite,
        tabular,
        formats,
        gpu,
        bitmaps,
        state,
        layout,
        hovered,
        scale,
        hairline_dip,
    );

    // Stroke the open concave outer edge at 2x hairline width inside the silhouette mask
    // so exactly a crisp 1px inner border sits along the ears, sides, and bottom—leaving y = 0 seamless.
    unsafe {
        brush.SetColor(&to_d2d_color(Theme::BORDER_HAIRLINE));
        ctx.DrawGeometry(&stroke_geom, brush, hairline_dip * 2.0, None);
        ctx.PopLayer();
    }

    // Release the ManuallyDrop geometric mask interface ref.
    let _ = ManuallyDrop::into_inner(layer_params.geometricMask);
    let _ = ManuallyDrop::into_inner(layer_params.opacityBrush);

    inner_result
}

#[allow(clippy::too_many_arguments)]
fn draw_notch_contents(
    d2d_factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    tabular: &IDWriteTypography,
    formats: &TextFormats,
    gpu: &GpuResources,
    bitmaps: &mut BitmapCache,
    state: &NotchState,
    layout: &LayoutSnapshot,
    hovered: Option<HitTarget>,
    scale: f32,
    hairline_dip: f32,
) -> Result<()> {
    let ctx = &gpu.d2d_context;
    let brush = &gpu.brush;

    // Pass 1: Non-body items (compact pill text + expanded header tabs/buttons/status).
    for item in &layout.items {
        if is_body_role(item.role) {
            continue;
        }
        draw_item(
            d2d_factory,
            dwrite,
            tabular,
            formats,
            ctx,
            brush,
            &gpu.dashed_stroke,
            &gpu.round_stroke,
            bitmaps,
            state,
            item,
            hovered,
            scale,
            hairline_dip,
        )?;
    }

    // Pass 2: Body items clipped strictly against `layout.body_clip`.
    let has_body_clip = layout.body_clip.w > 0.0 && layout.body_clip.h > 0.0;
    if has_body_clip {
        unsafe {
            ctx.PushAxisAlignedClip(&rect_to_d2d(layout.body_clip), D2D1_ANTIALIAS_MODE_ALIASED);
        }
        let mut res = Ok(());
        // Draw cards/controls before any populated drag-hover overlay.
        let mut drag_overlay: Option<&LayoutItem> = None;
        for item in &layout.items {
            if !is_body_role(item.role) {
                continue;
            }
            if matches!(
                item.role,
                LayoutRole::ShelfDropZone {
                    is_drag_hover: true,
                    empty: false,
                }
            ) {
                drag_overlay = Some(item);
                continue;
            }
            if let Err(err) = draw_item(
                d2d_factory,
                dwrite,
                tabular,
                formats,
                ctx,
                brush,
                &gpu.dashed_stroke,
                &gpu.round_stroke,
                bitmaps,
                state,
                item,
                hovered,
                scale,
                hairline_dip,
            ) {
                res = Err(err);
                break;
            }
        }
        if res.is_ok() {
            if let Some(overlay) = drag_overlay {
                res = draw_item(
                    d2d_factory,
                    dwrite,
                    tabular,
                    formats,
                    ctx,
                    brush,
                    &gpu.dashed_stroke,
                    &gpu.round_stroke,
                    bitmaps,
                    state,
                    overlay,
                    hovered,
                    scale,
                    hairline_dip,
                );
            }
        }
        unsafe {
            ctx.PopAxisAlignedClip();
        }
        res
    } else {
        Ok(())
    }
}

fn is_body_role(role: LayoutRole) -> bool {
    matches!(
        role,
        LayoutRole::ShelfDropZone { .. }
            | LayoutRole::ShelfCard { .. }
            | LayoutRole::ShelfCardRemove { .. }
            | LayoutRole::MediaArtwork
            | LayoutRole::MediaMeta
            | LayoutRole::MediaControlPrev
            | LayoutRole::MediaControlPlayPause { .. }
            | LayoutRole::MediaControlNext
            | LayoutRole::StatsClockCard
            | LayoutRole::StatsBatteryCard
            | LayoutRole::StatsCpuCard
            | LayoutRole::StatsRamCard
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_item(
    d2d_factory: &ID2D1Factory1,
    dwrite: &IDWriteFactory,
    tabular: &IDWriteTypography,
    formats: &TextFormats,
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    dashed_stroke: &ID2D1StrokeStyle,
    round_stroke: &ID2D1StrokeStyle,
    bitmaps: &mut BitmapCache,
    state: &NotchState,
    item: &LayoutItem,
    hovered: Option<HitTarget>,
    scale: f32,
    hairline_dip: f32,
) -> Result<()> {
    let is_hovered = item.target.is_some() && hovered == item.target;

    match item.role {
        LayoutRole::CompactPill => {}
        LayoutRole::CompactStatusLeft => {
            let mut text_rect = item.rect;
            let playing = item.detail == "playing";
            if playing && text_rect.w > 40.0 * scale {
                draw_playing_bars(
                    ctx,
                    brush,
                    text_rect.x,
                    text_rect.y + text_rect.h * 0.5,
                    scale,
                );
                let reserve = 13.0 * scale;
                text_rect.x += reserve;
                text_rect.w = (text_rect.w - reserve).max(0.0);
            }
            let color = if playing {
                Theme::TEXT_PRIMARY
            } else {
                Theme::TEXT_SECONDARY
            };
            draw_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.label,
                text_rect,
                &formats.compact_left,
                color,
                false,
            )?;
        }
        LayoutRole::CompactStatusRight => {
            draw_status_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.label,
                item.rect,
                &formats.compact_right,
                item.detail == "charging",
            )?;
        }
        LayoutRole::HeaderTab { active, .. } => {
            let rr = rounded_rect(item.rect, Theme::PILL_RADIUS * scale);
            if active {
                unsafe {
                    brush.SetColor(&to_d2d_color(Theme::SURFACE_ACTIVE_PILL));
                    ctx.FillRoundedRectangle(&rr, brush);
                }
            } else if is_hovered {
                unsafe {
                    brush.SetColor(&to_d2d_color(Theme::SURFACE_HOVER));
                    ctx.FillRoundedRectangle(&rr, brush);
                }
            }
            let (fmt, color) = if active {
                (&formats.tab_active, Theme::TEXT_PRIMARY)
            } else if is_hovered {
                (&formats.tab_inactive, Theme::TEXT_PRIMARY)
            } else {
                (&formats.tab_inactive, Theme::TEXT_SECONDARY)
            };
            draw_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.label,
                item.rect,
                fmt,
                color,
                true,
            )?;
        }
        LayoutRole::HeaderButton {
            active,
            destructive_on_hover,
        } => {
            let rr = rounded_rect(item.rect, Theme::PILL_RADIUS * scale);
            let text_color = if destructive_on_hover && is_hovered {
                unsafe {
                    brush.SetColor(&to_d2d_color_with_alpha(Theme::ACCENT_RED, 0.16));
                    ctx.FillRoundedRectangle(&rr, brush);
                    brush.SetColor(&to_d2d_color_with_alpha(Theme::ACCENT_RED, 0.4));
                    ctx.DrawRoundedRectangle(&rr, brush, hairline_dip, None);
                }
                Theme::ACCENT_RED
            } else if active {
                unsafe {
                    brush.SetColor(&to_d2d_color(Theme::SURFACE_ACTIVE_PILL));
                    ctx.FillRoundedRectangle(&rr, brush);
                }
                Theme::TEXT_PRIMARY
            } else if is_hovered {
                unsafe {
                    brush.SetColor(&to_d2d_color(Theme::SURFACE_HOVER));
                    ctx.FillRoundedRectangle(&rr, brush);
                }
                Theme::TEXT_PRIMARY
            } else {
                Theme::TEXT_SECONDARY
            };
            draw_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.label,
                item.rect,
                &formats.header_button,
                text_color,
                false,
            )?;
        }
        LayoutRole::HeaderStatus => {
            draw_status_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.label,
                item.rect,
                &formats.header_status,
                item.detail == "charging",
            )?;
        }
        LayoutRole::ShelfDropZone {
            is_drag_hover,
            empty,
        } => {
            let inset = 1.0 * scale;
            let zone = inset_rect(item.rect, inset);
            let rr = rounded_rect(zone, Theme::CARD_RADIUS * scale);
            let bg = if !empty {
                to_d2d_color_with_alpha(Theme::BG_OBSIDIAN, 0.82)
            } else if is_drag_hover {
                to_d2d_color(Theme::SURFACE_HOVER)
            } else {
                to_d2d_color_with_alpha(Theme::SURFACE_CARD, 0.6)
            };
            let border = if is_drag_hover {
                to_d2d_color_with_alpha(Theme::TEXT_PRIMARY, 0.55)
            } else {
                to_d2d_color_with_alpha(Theme::TEXT_TERTIARY, 0.65)
            };
            unsafe {
                brush.SetColor(&bg);
                ctx.FillRoundedRectangle(&rr, brush);
                brush.SetColor(&border);
                ctx.DrawRoundedRectangle(
                    &rr,
                    brush,
                    (1.0 * scale).max(hairline_dip),
                    dashed_stroke,
                );
            }

            let center_x = zone.x + zone.w * 0.5;
            let center_y = zone.y + zone.h * 0.5;
            let icon_color = if is_drag_hover {
                Theme::TEXT_PRIMARY
            } else {
                Theme::TEXT_TERTIARY
            };

            if empty {
                draw_drop_icon(
                    ctx,
                    brush,
                    round_stroke,
                    center_x,
                    center_y - 20.0 * scale,
                    scale,
                    icon_color,
                );
                let title_rect = RectDip {
                    x: zone.x + 12.0 * scale,
                    y: center_y - 2.0 * scale,
                    w: (zone.w - 24.0 * scale).max(0.0),
                    h: 18.0 * scale,
                };
                let detail_rect = RectDip {
                    x: zone.x + 12.0 * scale,
                    y: center_y + 18.0 * scale,
                    w: (zone.w - 24.0 * scale).max(0.0),
                    h: 16.0 * scale,
                };
                draw_text(
                    dwrite,
                    ctx,
                    brush,
                    tabular,
                    &item.label,
                    title_rect,
                    &formats.drop_title,
                    if is_drag_hover {
                        Theme::TEXT_PRIMARY
                    } else {
                        Theme::TEXT_SECONDARY
                    },
                    false,
                )?;
                draw_text(
                    dwrite,
                    ctx,
                    brush,
                    tabular,
                    &item.detail,
                    detail_rect,
                    &formats.drop_detail,
                    Theme::TEXT_TERTIARY,
                    false,
                )?;
            } else {
                let title_rect = RectDip {
                    x: zone.x + 12.0 * scale,
                    y: center_y - 10.0 * scale,
                    w: (zone.w - 24.0 * scale).max(0.0),
                    h: 20.0 * scale,
                };
                draw_text(
                    dwrite,
                    ctx,
                    brush,
                    tabular,
                    &item.label,
                    title_rect,
                    &formats.drop_title,
                    Theme::TEXT_PRIMARY,
                    false,
                )?;
            }
        }
        LayoutRole::ShelfCard {
            index,
            is_dir,
            selected,
            missing,
        } => {
            let remove_hovered = hovered == Some(HitTarget::ShelfCardRemove(index));
            let card_hovered = is_hovered || remove_hovered;
            let rr = rounded_rect(item.rect, Theme::CARD_RADIUS * scale);
            let bg = if card_hovered {
                Theme::SURFACE_HOVER
            } else {
                Theme::SURFACE_CARD
            };
            unsafe {
                brush.SetColor(&to_d2d_color(bg));
                ctx.FillRoundedRectangle(&rr, brush);
                if selected {
                    brush.SetColor(&to_d2d_color_with_alpha(Theme::TEXT_PRIMARY, 0.8));
                    ctx.DrawRoundedRectangle(&rr, brush, 1.2 * scale, None);
                } else if missing {
                    brush.SetColor(&to_d2d_color_with_alpha(Theme::ACCENT_RED, 0.45));
                    ctx.DrawRoundedRectangle(&rr, brush, hairline_dip, None);
                } else {
                    brush.SetColor(&to_d2d_color(Theme::BORDER_HAIRLINE));
                    ctx.DrawRoundedRectangle(&rr, brush, hairline_dip, None);
                }
            }

            let icon_size = (22.0 * scale).min(item.rect.h - 10.0 * scale).max(12.0);
            let icon_x = item.rect.x + 9.0 * scale;
            let icon_y = item.rect.y + (item.rect.h - icon_size) * 0.5;
            let icon_rect = RectDip {
                x: icon_x,
                y: icon_y,
                w: icon_size,
                h: icon_size,
            };

            let icon_key = state
                .shelf()
                .entries()
                .get(index)
                .map(|entry| entry.path.to_string_lossy().into_owned())
                .unwrap_or_default();

            if let Some(bmp) = bitmaps.get_and_touch(&icon_key) {
                unsafe {
                    ctx.DrawBitmap(
                        bmp,
                        Some(&rect_to_d2d(icon_rect)),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                }
            } else if is_dir {
                draw_folder_icon(d2d_factory, ctx, brush, round_stroke, icon_rect, scale)?;
            } else {
                draw_doc_icon(d2d_factory, ctx, brush, round_stroke, icon_rect, scale)?;
            }

            if selected {
                draw_check_badge(
                    ctx,
                    brush,
                    round_stroke,
                    icon_rect.x + icon_rect.w - 1.5 * scale,
                    icon_rect.y + icon_rect.h - 1.5 * scale,
                    scale,
                );
            }

            let text_left = icon_rect.x + icon_rect.w + 8.0 * scale;
            let right_reserve = 22.0 * scale;
            let text_w = (item.rect.x + item.rect.w - right_reserve - text_left).max(0.0);
            let title_rect = RectDip {
                x: text_left,
                y: item.rect.y + 8.0 * scale,
                w: text_w,
                h: 16.0 * scale,
            };
            let detail_rect = RectDip {
                x: text_left,
                y: item.rect.y + 24.0 * scale,
                w: text_w,
                h: 14.0 * scale,
            };
            draw_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.label,
                title_rect,
                &formats.card_title,
                if missing {
                    Theme::TEXT_TERTIARY
                } else {
                    Theme::TEXT_PRIMARY
                },
                false,
            )?;
            draw_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.detail,
                detail_rect,
                &formats.card_detail,
                if missing {
                    Theme::ACCENT_RED
                } else {
                    Theme::TEXT_SECONDARY
                },
                true,
            )?;
        }
        LayoutRole::ShelfCardRemove { index } => {
            let parent_hovered = hovered == Some(HitTarget::ShelfCard(index));
            let color = if is_hovered {
                let rr = rounded_rect(item.rect, item.rect.h * 0.5);
                unsafe {
                    brush.SetColor(&to_d2d_color_with_alpha(Theme::ACCENT_RED, 0.18));
                    ctx.FillRoundedRectangle(&rr, brush);
                }
                Theme::ACCENT_RED
            } else if parent_hovered {
                Theme::TEXT_PRIMARY
            } else {
                ColorRgba {
                    a: 0.55,
                    ..Theme::TEXT_TERTIARY
                }
            };
            draw_close_x(
                ctx,
                brush,
                round_stroke,
                item.rect.x + item.rect.w * 0.5,
                item.rect.y + item.rect.h * 0.5,
                3.4 * scale,
                1.25 * scale,
                color,
            );
        }
        LayoutRole::MediaArtwork => {
            let radius = Theme::CARD_RADIUS * scale;
            let rr = rounded_rect(item.rect, radius);
            if let Some(bmp) = bitmaps.get_and_touch(&item.label) {
                let art_geom = unsafe { d2d_factory.CreateRoundedRectangleGeometry(&rr)? };
                let art_mask: ID2D1Geometry = art_geom.cast()?;
                let params = D2D1_LAYER_PARAMETERS1 {
                    contentBounds: rect_to_d2d(item.rect),
                    geometricMask: ManuallyDrop::new(Some(art_mask)),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: identity_matrix!(),
                    opacity: 1.0,
                    opacityBrush: ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                };
                unsafe {
                    ctx.PushLayer(&params, None);
                    ctx.DrawBitmap(
                        bmp,
                        Some(&rect_to_d2d(item.rect)),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                    ctx.PopLayer();
                    brush.SetColor(&to_d2d_color(Theme::BORDER_HAIRLINE));
                    ctx.DrawRoundedRectangle(&rr, brush, hairline_dip, None);
                }
                let _ = ManuallyDrop::into_inner(params.geometricMask);
                let _ = ManuallyDrop::into_inner(params.opacityBrush);
            } else {
                unsafe {
                    brush.SetColor(&to_d2d_color(Theme::SURFACE_CARD));
                    ctx.FillRoundedRectangle(&rr, brush);
                    brush.SetColor(&to_d2d_color(Theme::BORDER_HAIRLINE));
                    ctx.DrawRoundedRectangle(&rr, brush, hairline_dip, None);
                }
                draw_music_note_icon(
                    ctx,
                    brush,
                    round_stroke,
                    item.rect.x + item.rect.w * 0.5,
                    item.rect.y + item.rect.h * 0.5,
                    scale,
                );
            }
        }
        LayoutRole::MediaMeta => {
            let title_rect = RectDip {
                x: item.rect.x,
                y: item.rect.y,
                w: item.rect.w,
                h: 21.0 * scale,
            };
            let detail_rect = RectDip {
                x: item.rect.x,
                y: item.rect.y + 21.0 * scale,
                w: item.rect.w,
                h: 18.0 * scale,
            };
            draw_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.label,
                title_rect,
                &formats.media_title,
                Theme::TEXT_PRIMARY,
                false,
            )?;
            draw_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.detail,
                detail_rect,
                &formats.media_detail,
                Theme::TEXT_SECONDARY,
                false,
            )?;
        }
        LayoutRole::MediaControlPrev => {
            let rr = rounded_rect(item.rect, Theme::PILL_RADIUS * scale);
            unsafe {
                brush.SetColor(&to_d2d_color(if is_hovered {
                    Theme::SURFACE_HOVER
                } else {
                    Theme::SURFACE_CARD
                }));
                ctx.FillRoundedRectangle(&rr, brush);
                brush.SetColor(&to_d2d_color(Theme::BORDER_HAIRLINE));
                ctx.DrawRoundedRectangle(&rr, brush, hairline_dip, None);
            }
            draw_skip_icon(
                d2d_factory,
                ctx,
                brush,
                item.rect.x + item.rect.w * 0.5,
                item.rect.y + item.rect.h * 0.5,
                scale,
                false,
                Theme::TEXT_PRIMARY,
            )?;
        }
        LayoutRole::MediaControlPlayPause { is_playing } => {
            let rr = rounded_rect(item.rect, Theme::PILL_RADIUS * scale);
            let bg = if is_hovered {
                ColorRgba {
                    a: 0.9,
                    ..Theme::TEXT_PRIMARY
                }
            } else {
                Theme::TEXT_PRIMARY
            };
            unsafe {
                brush.SetColor(&to_d2d_color(bg));
                ctx.FillRoundedRectangle(&rr, brush);
            }
            let cx = item.rect.x + item.rect.w * 0.5;
            let cy = item.rect.y + item.rect.h * 0.5;
            if is_playing {
                draw_pause_icon(ctx, brush, cx, cy, scale, Theme::BG_OBSIDIAN);
            } else {
                draw_play_icon(d2d_factory, ctx, brush, cx, cy, scale, Theme::BG_OBSIDIAN)?;
            }
        }
        LayoutRole::MediaControlNext => {
            let rr = rounded_rect(item.rect, Theme::PILL_RADIUS * scale);
            unsafe {
                brush.SetColor(&to_d2d_color(if is_hovered {
                    Theme::SURFACE_HOVER
                } else {
                    Theme::SURFACE_CARD
                }));
                ctx.FillRoundedRectangle(&rr, brush);
                brush.SetColor(&to_d2d_color(Theme::BORDER_HAIRLINE));
                ctx.DrawRoundedRectangle(&rr, brush, hairline_dip, None);
            }
            draw_skip_icon(
                d2d_factory,
                ctx,
                brush,
                item.rect.x + item.rect.w * 0.5,
                item.rect.y + item.rect.h * 0.5,
                scale,
                true,
                Theme::TEXT_PRIMARY,
            )?;
        }
        LayoutRole::StatsClockCard => {
            draw_stat_card_bg(ctx, brush, item.rect, scale, hairline_dip);
            let pad_x = 12.0 * scale;
            let inner_w = (item.rect.w - pad_x * 2.0).max(0.0);
            let clock_rect = RectDip {
                x: item.rect.x + pad_x,
                y: item.rect.y + 12.0 * scale,
                w: inner_w,
                h: 28.0 * scale,
            };
            let date_rect = RectDip {
                x: item.rect.x + pad_x,
                y: item.rect.y + 40.0 * scale,
                w: inner_w,
                h: 18.0 * scale,
            };
            draw_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.label,
                clock_rect,
                &formats.stats_clock,
                Theme::TEXT_PRIMARY,
                true,
            )?;
            draw_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.detail,
                date_rect,
                &formats.stats_detail,
                Theme::TEXT_SECONDARY,
                false,
            )?;
        }
        LayoutRole::StatsBatteryCard => {
            draw_stat_card_bg(ctx, brush, item.rect, scale, hairline_dip);
            let pad_x = 12.0 * scale;
            let battery_pct = state.stats().battery_percent;
            let is_charging = state.stats().is_charging;
            let icon_y = item.rect.y + 22.0 * scale;
            draw_battery_icon(
                ctx,
                brush,
                item.rect.x + pad_x,
                icon_y,
                battery_pct,
                is_charging,
                scale,
            );
            let pct_rect = RectDip {
                x: item.rect.x + pad_x + 28.0 * scale,
                y: item.rect.y + 10.0 * scale,
                w: (item.rect.w - pad_x * 2.0 - 28.0 * scale).max(0.0),
                h: 24.0 * scale,
            };
            let detail_rect = RectDip {
                x: item.rect.x + pad_x,
                y: item.rect.y + 40.0 * scale,
                w: (item.rect.w - pad_x * 2.0).max(0.0),
                h: 18.0 * scale,
            };
            draw_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.label,
                pct_rect,
                &formats.stats_battery,
                Theme::TEXT_PRIMARY,
                true,
            )?;
            draw_text(
                dwrite,
                ctx,
                brush,
                tabular,
                &item.detail,
                detail_rect,
                &formats.stats_detail,
                if is_charging {
                    Theme::ACCENT_GREEN
                } else {
                    Theme::TEXT_SECONDARY
                },
                false,
            )?;
        }
        LayoutRole::StatsCpuCard => {
            draw_meter_card(
                dwrite,
                ctx,
                brush,
                tabular,
                formats,
                item,
                state.stats().cpu_percent,
                scale,
                hairline_dip,
            )?;
        }
        LayoutRole::StatsRamCard => {
            draw_meter_card(
                dwrite,
                ctx,
                brush,
                tabular,
                formats,
                item,
                state.stats().ram_percent,
                scale,
                hairline_dip,
            )?;
        }
    }

    Ok(())
}

fn draw_stat_card_bg(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    rect: RectDip,
    scale: f32,
    hairline_dip: f32,
) {
    let rr = rounded_rect(rect, Theme::CARD_RADIUS * scale);
    unsafe {
        brush.SetColor(&to_d2d_color(Theme::SURFACE_CARD));
        ctx.FillRoundedRectangle(&rr, brush);
        brush.SetColor(&to_d2d_color(Theme::BORDER_HAIRLINE));
        ctx.DrawRoundedRectangle(&rr, brush, hairline_dip, None);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_meter_card(
    dwrite: &IDWriteFactory,
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    tabular: &IDWriteTypography,
    formats: &TextFormats,
    item: &LayoutItem,
    raw_percent: f32,
    scale: f32,
    hairline_dip: f32,
) -> Result<()> {
    draw_stat_card_bg(ctx, brush, item.rect, scale, hairline_dip);
    let pad_x = 12.0 * scale;
    let inner_w = (item.rect.w - pad_x * 2.0).max(0.0);
    let label_rect = RectDip {
        x: item.rect.x + pad_x,
        y: item.rect.y + 13.0 * scale,
        w: inner_w * 0.25,
        h: 18.0 * scale,
    };
    let value_rect = RectDip {
        x: item.rect.x + pad_x + inner_w * 0.25,
        y: item.rect.y + 13.0 * scale,
        w: inner_w * 0.75,
        h: 18.0 * scale,
    };
    draw_text(
        dwrite,
        ctx,
        brush,
        tabular,
        &item.label,
        label_rect,
        &formats.stats_label,
        Theme::TEXT_SECONDARY,
        false,
    )?;
    draw_text(
        dwrite,
        ctx,
        brush,
        tabular,
        &item.detail,
        value_rect,
        &formats.stats_value,
        Theme::TEXT_PRIMARY,
        true,
    )?;

    let pct = if raw_percent.is_finite() {
        raw_percent.clamp(0.0, 100.0)
    } else {
        0.0
    };
    let track_h = 5.0 * scale;
    let track_rect = RectDip {
        x: item.rect.x + pad_x,
        y: item.rect.y + item.rect.h - 19.0 * scale,
        w: inner_w,
        h: track_h,
    };
    let track_rr = rounded_rect(track_rect, track_h * 0.5);
    unsafe {
        brush.SetColor(&to_d2d_color(Theme::SURFACE_ACTIVE_PILL));
        ctx.FillRoundedRectangle(&track_rr, brush);
    }

    if pct > 0.0 && inner_w > 0.0 {
        let fill_w = (inner_w * (pct / 100.0)).max(track_h.min(inner_w));
        let fill_rect = RectDip {
            w: fill_w,
            ..track_rect
        };
        let fill_rr = rounded_rect(fill_rect, track_h * 0.5);
        let fill_color = if pct >= 90.0 {
            Theme::ACCENT_RED
        } else {
            Theme::TEXT_PRIMARY
        };
        unsafe {
            brush.SetColor(&to_d2d_color(fill_color));
            ctx.FillRoundedRectangle(&fill_rr, brush);
        }
    }

    Ok(())
}

fn battery_range_utf16(text: &str) -> Option<(u32, u32)> {
    if let Some(sep_byte) = text.rfind("  ") {
        let batt_byte = sep_byte + 2;
        if batt_byte < text.len() {
            let start = text[..batt_byte].encode_utf16().count() as u32;
            let len = text[batt_byte..].encode_utf16().count() as u32;
            return Some((start, len));
        }
    } else if text.ends_with('%') && !text.is_empty() {
        return Some((0, text.encode_utf16().count() as u32));
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn draw_status_text(
    dwrite: &IDWriteFactory,
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    tabular: &IDWriteTypography,
    text: &str,
    rect: RectDip,
    format: &IDWriteTextFormat,
    is_charging: bool,
) -> Result<()> {
    if text.is_empty() || rect.w <= 0.0 || rect.h <= 0.0 {
        return Ok(());
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let layout = unsafe { dwrite.CreateTextLayout(&wide, format, rect.w, rect.h)? };
    unsafe {
        layout.SetTypography(
            tabular,
            DWRITE_TEXT_RANGE {
                startPosition: 0,
                length: wide.len() as u32,
            },
        )?;
    }

    let batt_color = if is_charging {
        Theme::ACCENT_GREEN
    } else {
        Theme::TEXT_SECONDARY
    };
    let batt_brush = if let Some((start, len)) = battery_range_utf16(text) {
        let b = unsafe { ctx.CreateSolidColorBrush(&to_d2d_color(batt_color), None)? };
        let effect: IUnknown = b.cast()?;
        unsafe {
            layout.SetDrawingEffect(
                Some(&effect),
                DWRITE_TEXT_RANGE {
                    startPosition: start,
                    length: len,
                },
            )?;
        }
        Some(b)
    } else {
        None
    };

    unsafe {
        brush.SetColor(&to_d2d_color(Theme::TEXT_PRIMARY));
        ctx.DrawTextLayout(
            pt!((rect.x, rect.y)),
            &layout,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
        );
    }
    drop(batt_brush);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    dwrite: &IDWriteFactory,
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    tabular: &IDWriteTypography,
    text: &str,
    rect: RectDip,
    format: &IDWriteTextFormat,
    color: ColorRgba,
    use_tabular: bool,
) -> Result<()> {
    if text.is_empty() || rect.w <= 0.0 || rect.h <= 0.0 {
        return Ok(());
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let layout = unsafe { dwrite.CreateTextLayout(&wide, format, rect.w, rect.h)? };
    if use_tabular {
        unsafe {
            layout.SetTypography(
                tabular,
                DWRITE_TEXT_RANGE {
                    startPosition: 0,
                    length: wide.len() as u32,
                },
            )?;
        }
    }
    unsafe {
        brush.SetColor(&to_d2d_color(color));
        ctx.DrawTextLayout(
            pt!((rect.x, rect.y)),
            &layout,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
        );
    }
    Ok(())
}

fn create_notch_geometry(
    d2d_factory: &ID2D1Factory1,
    spec: &NotchPathSpec,
    closed: bool,
) -> Result<ID2D1PathGeometry> {
    let geom = unsafe { d2d_factory.CreatePathGeometry()? };
    let sink = unsafe { geom.Open()? };
    unsafe {
        let begin_mode = if closed {
            D2D1_FIGURE_BEGIN_FILLED
        } else {
            D2D1_FIGURE_BEGIN_HOLLOW
        };
        sink.BeginFigure(pt!(spec.left_ear_start), begin_mode);

        if spec.ear_radius > 0.0 {
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt!(spec.left_ear_cp1),
                point2: pt!(spec.left_ear_cp2),
                point3: pt!(spec.left_ear_end),
            });
        } else {
            sink.AddLine(pt!(spec.left_ear_end));
        }

        sink.AddLine(pt!(spec.bottom_left_start));

        if spec.bottom_radius > 0.0 {
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: pt!(spec.bottom_left_end),
                size: D2D_SIZE_F {
                    width: spec.bottom_radius,
                    height: spec.bottom_radius,
                },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
        } else {
            sink.AddLine(pt!(spec.bottom_left_end));
        }

        sink.AddLine(pt!(spec.bottom_right_start));

        if spec.bottom_radius > 0.0 {
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: pt!(spec.bottom_right_end),
                size: D2D_SIZE_F {
                    width: spec.bottom_radius,
                    height: spec.bottom_radius,
                },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
        } else {
            sink.AddLine(pt!(spec.bottom_right_end));
        }

        sink.AddLine(pt!(spec.right_ear_start));

        if spec.ear_radius > 0.0 {
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: pt!(spec.right_ear_cp1),
                point2: pt!(spec.right_ear_cp2),
                point3: pt!(spec.right_ear_end),
            });
        } else {
            sink.AddLine(pt!(spec.right_ear_end));
        }

        sink.EndFigure(if closed {
            D2D1_FIGURE_END_CLOSED
        } else {
            D2D1_FIGURE_END_OPEN
        });
        sink.Close()?;
    }
    Ok(geom.into())
}

fn draw_playing_bars(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    x: f32,
    center_y: f32,
    scale: f32,
) {
    let w = 2.0 * scale;
    let gap = 1.5 * scale;
    let max_h = 9.0 * scale;
    let base_y = center_y + max_h * 0.5;
    let heights = [5.0 * scale, 9.0 * scale, 6.0 * scale];
    unsafe {
        brush.SetColor(&to_d2d_color(Theme::ACCENT_GREEN));
    }
    for (i, h) in heights.iter().enumerate() {
        let bx = x + i as f32 * (w + gap);
        let rr = rounded_rect(
            RectDip {
                x: bx,
                y: base_y - h,
                w,
                h: *h,
            },
            w * 0.5,
        );
        unsafe {
            ctx.FillRoundedRectangle(&rr, brush);
        }
    }
}

fn draw_drop_icon(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    round_stroke: &ID2D1StrokeStyle,
    cx: f32,
    cy: f32,
    scale: f32,
    color: ColorRgba,
) {
    let sw = 1.4 * scale;
    let hw = 8.0 * scale;
    unsafe {
        brush.SetColor(&to_d2d_color(color));
        // Tray
        ctx.DrawLine(
            pt!((cx - hw, cy + 2.0 * scale)),
            pt!((cx - hw, cy + 6.5 * scale)),
            brush,
            sw,
            round_stroke,
        );
        ctx.DrawLine(
            pt!((cx - hw, cy + 6.5 * scale)),
            pt!((cx + hw, cy + 6.5 * scale)),
            brush,
            sw,
            round_stroke,
        );
        ctx.DrawLine(
            pt!((cx + hw, cy + 6.5 * scale)),
            pt!((cx + hw, cy + 2.0 * scale)),
            brush,
            sw,
            round_stroke,
        );
        // Down arrow
        ctx.DrawLine(
            pt!((cx, cy - 6.5 * scale)),
            pt!((cx, cy + 2.5 * scale)),
            brush,
            sw,
            round_stroke,
        );
        ctx.DrawLine(
            pt!((cx - 3.6 * scale, cy - 1.0 * scale)),
            pt!((cx, cy + 2.6 * scale)),
            brush,
            sw,
            round_stroke,
        );
        ctx.DrawLine(
            pt!((cx + 3.6 * scale, cy - 1.0 * scale)),
            pt!((cx, cy + 2.6 * scale)),
            brush,
            sw,
            round_stroke,
        );
    }
}

fn draw_folder_icon(
    d2d_factory: &ID2D1Factory1,
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    round_stroke: &ID2D1StrokeStyle,
    rect: RectDip,
    scale: f32,
) -> Result<()> {
    let x = rect.x + 2.0 * scale;
    let y = rect.y + 4.0 * scale;
    let w = (rect.w - 4.0 * scale).max(6.0);
    let h = (rect.h - 8.0 * scale).max(6.0);
    let tab_w = w * 0.42;
    let tab_h = 2.6 * scale;

    let geom = unsafe { d2d_factory.CreatePathGeometry()? };
    let sink = unsafe { geom.Open()? };
    unsafe {
        sink.BeginFigure(pt!((x, y + tab_h)), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(pt!((x, y)));
        sink.AddLine(pt!((x + tab_w, y)));
        sink.AddLine(pt!((x + tab_w + 2.2 * scale, y + tab_h)));
        sink.AddLine(pt!((x + w, y + tab_h)));
        sink.AddLine(pt!((x + w, y + h)));
        sink.AddLine(pt!((x, y + h)));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;

        brush.SetColor(&to_d2d_color_with_alpha(Theme::TEXT_TERTIARY, 0.28));
        ctx.FillGeometry(&geom, brush, None);
        brush.SetColor(&to_d2d_color(Theme::TEXT_SECONDARY));
        ctx.DrawGeometry(&geom, brush, 1.2 * scale, round_stroke);
    }
    Ok(())
}

fn draw_doc_icon(
    d2d_factory: &ID2D1Factory1,
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    round_stroke: &ID2D1StrokeStyle,
    rect: RectDip,
    scale: f32,
) -> Result<()> {
    let x = rect.x + 4.0 * scale;
    let y = rect.y + 2.0 * scale;
    let w = (rect.w - 8.0 * scale).max(6.0);
    let h = (rect.h - 4.0 * scale).max(8.0);
    let fold = (4.5 * scale).min(w * 0.4).min(h * 0.35);

    let geom = unsafe { d2d_factory.CreatePathGeometry()? };
    let sink = unsafe { geom.Open()? };
    unsafe {
        sink.BeginFigure(pt!((x, y)), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(pt!((x + w - fold, y)));
        sink.AddLine(pt!((x + w, y + fold)));
        sink.AddLine(pt!((x + w, y + h)));
        sink.AddLine(pt!((x, y + h)));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;

        brush.SetColor(&to_d2d_color_with_alpha(Theme::TEXT_TERTIARY, 0.2));
        ctx.FillGeometry(&geom, brush, None);
        brush.SetColor(&to_d2d_color(Theme::TEXT_SECONDARY));
        ctx.DrawGeometry(&geom, brush, 1.2 * scale, round_stroke);
        ctx.DrawLine(
            pt!((x + w - fold, y)),
            pt!((x + w - fold, y + fold)),
            brush,
            1.1 * scale,
            round_stroke,
        );
        ctx.DrawLine(
            pt!((x + w - fold, y + fold)),
            pt!((x + w, y + fold)),
            brush,
            1.1 * scale,
            round_stroke,
        );
    }
    Ok(())
}

fn draw_check_badge(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    round_stroke: &ID2D1StrokeStyle,
    cx: f32,
    cy: f32,
    scale: f32,
) {
    let r = 5.5 * scale;
    let ellipse = D2D1_ELLIPSE {
        point: pt!((cx, cy)),
        radiusX: r,
        radiusY: r,
    };
    unsafe {
        brush.SetColor(&to_d2d_color(Theme::TEXT_PRIMARY));
        ctx.FillEllipse(&ellipse, brush);
        brush.SetColor(&to_d2d_color(Theme::BG_OBSIDIAN));
        ctx.DrawEllipse(&ellipse, brush, 1.0 * scale, None);
        ctx.DrawLine(
            pt!((cx - 2.3 * scale, cy + 0.1 * scale)),
            pt!((cx - 0.5 * scale, cy + 2.0 * scale)),
            brush,
            1.4 * scale,
            round_stroke,
        );
        ctx.DrawLine(
            pt!((cx - 0.5 * scale, cy + 2.0 * scale)),
            pt!((cx + 2.6 * scale, cy - 1.9 * scale)),
            brush,
            1.4 * scale,
            round_stroke,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_close_x(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    round_stroke: &ID2D1StrokeStyle,
    cx: f32,
    cy: f32,
    half: f32,
    stroke_w: f32,
    color: ColorRgba,
) {
    unsafe {
        brush.SetColor(&to_d2d_color(color));
        ctx.DrawLine(
            pt!((cx - half, cy - half)),
            pt!((cx + half, cy + half)),
            brush,
            stroke_w,
            round_stroke,
        );
        ctx.DrawLine(
            pt!((cx + half, cy - half)),
            pt!((cx - half, cy + half)),
            brush,
            stroke_w,
            round_stroke,
        );
    }
}

fn draw_music_note_icon(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    round_stroke: &ID2D1StrokeStyle,
    cx: f32,
    cy: f32,
    scale: f32,
) {
    let left_x = cx - 6.0 * scale;
    let right_x = cx + 6.0 * scale;
    let head_l = D2D1_ELLIPSE {
        point: pt!((left_x - 2.0 * scale, cy + 7.5 * scale)),
        radiusX: 3.4 * scale,
        radiusY: 2.5 * scale,
    };
    let head_r = D2D1_ELLIPSE {
        point: pt!((right_x - 2.0 * scale, cy + 5.5 * scale)),
        radiusX: 3.4 * scale,
        radiusY: 2.5 * scale,
    };
    unsafe {
        brush.SetColor(&to_d2d_color(Theme::TEXT_TERTIARY));
        ctx.FillEllipse(&head_l, brush);
        ctx.FillEllipse(&head_r, brush);
        ctx.DrawLine(
            pt!((left_x + 1.0 * scale, cy + 7.0 * scale)),
            pt!((left_x + 1.0 * scale, cy - 8.5 * scale)),
            brush,
            1.6 * scale,
            round_stroke,
        );
        ctx.DrawLine(
            pt!((right_x + 1.0 * scale, cy + 5.0 * scale)),
            pt!((right_x + 1.0 * scale, cy - 10.5 * scale)),
            brush,
            1.6 * scale,
            round_stroke,
        );
        ctx.DrawLine(
            pt!((left_x + 1.0 * scale, cy - 8.5 * scale)),
            pt!((right_x + 1.0 * scale, cy - 10.5 * scale)),
            brush,
            2.4 * scale,
            round_stroke,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_skip_icon(
    d2d_factory: &ID2D1Factory1,
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    cx: f32,
    cy: f32,
    scale: f32,
    is_next: bool,
    color: ColorRgba,
) -> Result<()> {
    let dir = if is_next { 1.0 } else { -1.0 };
    let tri_base = cx - dir * 4.2 * scale;
    let tri_tip = cx + dir * 2.8 * scale;
    let hh = 4.5 * scale;
    let bar_x = cx + dir * 3.8 * scale;
    let bar_w = 1.8 * scale;

    let geom = unsafe { d2d_factory.CreatePathGeometry()? };
    let sink = unsafe { geom.Open()? };
    unsafe {
        sink.BeginFigure(pt!((tri_base, cy - hh)), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(pt!((tri_tip, cy)));
        sink.AddLine(pt!((tri_base, cy + hh)));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;

        brush.SetColor(&to_d2d_color(color));
        ctx.FillGeometry(&geom, brush, None);
        let bar = rounded_rect(
            RectDip {
                x: bar_x - bar_w * 0.5,
                y: cy - hh,
                w: bar_w,
                h: hh * 2.0,
            },
            bar_w * 0.5,
        );
        ctx.FillRoundedRectangle(&bar, brush);
    }
    Ok(())
}

fn draw_play_icon(
    d2d_factory: &ID2D1Factory1,
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    cx: f32,
    cy: f32,
    scale: f32,
    color: ColorRgba,
) -> Result<()> {
    let ox = cx + 0.8 * scale;
    let hw = 4.4 * scale;
    let hh = 5.4 * scale;
    let geom = unsafe { d2d_factory.CreatePathGeometry()? };
    let sink = unsafe { geom.Open()? };
    unsafe {
        sink.BeginFigure(pt!((ox - hw, cy - hh)), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(pt!((ox + hw, cy)));
        sink.AddLine(pt!((ox - hw, cy + hh)));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;

        brush.SetColor(&to_d2d_color(color));
        ctx.FillGeometry(&geom, brush, None);
    }
    Ok(())
}

fn draw_pause_icon(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    cx: f32,
    cy: f32,
    scale: f32,
    color: ColorRgba,
) {
    let bar_w = 2.8 * scale;
    let bar_h = 10.5 * scale;
    let gap = 3.0 * scale;
    let left = rounded_rect(
        RectDip {
            x: cx - gap * 0.5 - bar_w,
            y: cy - bar_h * 0.5,
            w: bar_w,
            h: bar_h,
        },
        bar_w * 0.5,
    );
    let right = rounded_rect(
        RectDip {
            x: cx + gap * 0.5,
            y: cy - bar_h * 0.5,
            w: bar_w,
            h: bar_h,
        },
        bar_w * 0.5,
    );
    unsafe {
        brush.SetColor(&to_d2d_color(color));
        ctx.FillRoundedRectangle(&left, brush);
        ctx.FillRoundedRectangle(&right, brush);
    }
}

fn draw_battery_icon(
    ctx: &ID2D1DeviceContext,
    brush: &ID2D1SolidColorBrush,
    x: f32,
    center_y: f32,
    battery_pct: Option<u8>,
    is_charging: bool,
    scale: f32,
) {
    let w = 20.0 * scale;
    let h = 10.5 * scale;
    let top = center_y - h * 0.5;
    let body = rounded_rect(RectDip { x, y: top, w, h }, 2.4 * scale);
    let nub = rounded_rect(
        RectDip {
            x: x + w + 1.0 * scale,
            y: center_y - 2.2 * scale,
            w: 1.8 * scale,
            h: 4.4 * scale,
        },
        0.9 * scale,
    );

    let pct_val = battery_pct
        .map(|p| p.min(100) as f32 / 100.0)
        .unwrap_or(0.0);
    let fill_color = if is_charging {
        Theme::ACCENT_GREEN
    } else if battery_pct.is_some_and(|p| p <= 20) {
        Theme::ACCENT_RED
    } else {
        Theme::TEXT_PRIMARY
    };

    unsafe {
        brush.SetColor(&to_d2d_color(Theme::TEXT_SECONDARY));
        ctx.DrawRoundedRectangle(&body, brush, 1.1 * scale, None);
        ctx.FillRoundedRectangle(&nub, brush);

        if pct_val > 0.0 {
            let pad = 2.1 * scale;
            let inner_w = (w - pad * 2.0).max(0.0);
            let inner_h = (h - pad * 2.0).max(0.0);
            let fill = rounded_rect(
                RectDip {
                    x: x + pad,
                    y: top + pad,
                    w: (inner_w * pct_val).max(1.5 * scale),
                    h: inner_h,
                },
                1.0 * scale,
            );
            brush.SetColor(&to_d2d_color(fill_color));
            ctx.FillRoundedRectangle(&fill, brush);
        }
    }
}

fn rect_to_d2d(r: RectDip) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.x + r.w,
        bottom: r.y + r.h,
    }
}

fn rounded_rect(r: RectDip, radius: f32) -> D2D1_ROUNDED_RECT {
    let clamped = radius.min(r.w * 0.5).min(r.h * 0.5).max(0.0);
    D2D1_ROUNDED_RECT {
        rect: rect_to_d2d(r),
        radiusX: clamped,
        radiusY: clamped,
    }
}

fn inset_rect(r: RectDip, inset: f32) -> RectDip {
    let w = (r.w - inset * 2.0).max(0.0);
    let h = (r.h - inset * 2.0).max(0.0);
    RectDip {
        x: r.x + inset,
        y: r.y + inset,
        w,
        h,
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale.clamp(MIN_SCALE, MAX_SCALE)
    } else {
        1.0
    }
}

fn sanitize_dpi(dpi_scale: f32) -> f32 {
    if dpi_scale.is_finite() && dpi_scale > 0.0 {
        dpi_scale
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::core::events::AppEvent;
    use crate::core::state::{ActiveTab, MediaState, StatsState};
    use crate::platform::window::OverlayWindow;
    use crate::shelf_store::ShelfStore;
    use crate::ui::layout::compute_layout;
    use std::sync::{mpsc, Mutex};

    static GPU_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn icon_cache_evicts_oldest_when_over_capacity() {
        let mut cache = IconCacheTracker::new(2);
        cache.touch("a");
        cache.touch("b");
        cache.touch("c");
        assert!(!cache.contains("a"));
        assert!(cache.contains("b") && cache.contains("c"));
    }

    #[test]
    fn icon_cache_touch_promotes_existing_entry_and_handles_zero_capacity() {
        let mut cache = IconCacheTracker::new(2);
        assert!(cache.touch("a").is_empty());
        assert!(cache.touch("b").is_empty());
        assert!(cache.touch("a").is_empty());
        let evicted = cache.touch("c");
        assert_eq!(evicted, vec!["b".to_string()]);
        assert!(cache.contains("a"));
        assert!(!cache.contains("b"));
        assert!(cache.contains("c"));
        assert_eq!(cache.len(), 2);

        let mut zero = IconCacheTracker::new(0);
        assert!(zero.touch("x").is_empty());
        assert!(!zero.contains("x"));
        assert!(zero.is_empty());
    }

    #[test]
    fn concave_notch_path_has_flush_top_ears_and_quarter_circle_midpoints() {
        let outline = NotchOutline::from_progress(Theme::MAX_CANVAS_W, 1.0, 1.0);
        let spec = build_notch_path_spec(&outline);

        assert_eq!(
            spec.left_ear_start,
            (outline.body_left - outline.ear_radius, 0.0)
        );
        assert_eq!(spec.left_ear_end, (outline.body_left, outline.ear_radius));
        assert_eq!(
            spec.right_ear_start,
            (outline.body_right, outline.ear_radius)
        );
        assert_eq!(
            spec.right_ear_end,
            (outline.body_right + outline.ear_radius, 0.0)
        );
        assert_eq!(spec.left_ear_cp1.1, 0.0);
        assert_eq!(spec.right_ear_cp2.1, 0.0);
        assert_eq!(spec.bottom_left_end.1, outline.body_height);
        assert_eq!(spec.bottom_right_start.1, outline.body_height);

        // Evaluate cubic Bezier at t = 0.5 and verify distance from left ear circle center equals ear_radius.
        let mx = 0.125 * spec.left_ear_start.0
            + 0.375 * spec.left_ear_cp1.0
            + 0.375 * spec.left_ear_cp2.0
            + 0.125 * spec.left_ear_end.0;
        let my = 0.125 * spec.left_ear_start.1
            + 0.375 * spec.left_ear_cp1.1
            + 0.375 * spec.left_ear_cp2.1
            + 0.125 * spec.left_ear_end.1;
        let cx = outline.body_left - outline.ear_radius;
        let cy = outline.ear_radius;
        let dist = ((mx - cx).powi(2) + (my - cy).powi(2)).sqrt();
        assert!((dist - outline.ear_radius).abs() < 0.01);

        // Right ear symmetry check.
        let r_mx = 0.125 * spec.right_ear_start.0
            + 0.375 * spec.right_ear_cp1.0
            + 0.375 * spec.right_ear_cp2.0
            + 0.125 * spec.right_ear_end.0;
        let r_my = 0.125 * spec.right_ear_start.1
            + 0.375 * spec.right_ear_cp1.1
            + 0.375 * spec.right_ear_cp2.1
            + 0.125 * spec.right_ear_end.1;
        assert!((r_mx - (outline.canvas_w - mx)).abs() < 0.01);
        assert!((r_my - my).abs() < 0.01);
    }

    #[test]
    fn color_conversion_preserves_straight_srgb_channels_and_scales_alpha() {
        let c = ColorRgba::from_rgba8(0x80, 0x40, 0x20, 0x80);
        let d2d = to_d2d_color(c);
        assert!((d2d.r - c.r).abs() < f32::EPSILON);
        assert!((d2d.g - c.g).abs() < f32::EPSILON);
        assert!((d2d.b - c.b).abs() < f32::EPSILON);
        assert!((d2d.a - c.a).abs() < f32::EPSILON);

        let scaled = to_d2d_color_with_alpha(Theme::BG_OBSIDIAN, 0.75);
        assert!((scaled.r - Theme::BG_OBSIDIAN.r).abs() < f32::EPSILON);
        assert!((scaled.g - Theme::BG_OBSIDIAN.g).abs() < f32::EPSILON);
        assert!((scaled.b - Theme::BG_OBSIDIAN.b).abs() < f32::EPSILON);
        assert!((scaled.a - 0.75).abs() < f32::EPSILON);

        let clamped = to_d2d_color_with_alpha(Theme::BG_OBSIDIAN, f32::NAN);
        assert!((clamped.a - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn battery_range_utf16_highlights_only_battery_segment() {
        assert_eq!(battery_range_utf16("02:55  100%"), Some((7, 4)));
        assert_eq!(battery_range_utf16("02:55"), None);
        assert_eq!(battery_range_utf16("84%"), Some((0, 3)));
        assert_eq!(battery_range_utf16("--:--"), None);
        assert_eq!(battery_range_utf16(""), None);
    }

    #[test]
    fn device_lost_error_detection_matches_dxgi_and_d2d_codes() {
        assert!(is_device_lost_hr(DXGI_ERROR_DEVICE_REMOVED));
        assert!(is_device_lost_hr(DXGI_ERROR_DEVICE_RESET));
        assert!(is_device_lost_hr(D2DERR_RECREATE_TARGET));
        assert!(!is_device_lost_hr(HRESULT(0)));
        assert!(!is_device_lost_hr(HRESULT(0x8007_0057u32 as i32)));
    }

    #[test]
    fn renderer_smoke_renders_all_phases_and_tabs_and_handles_resize() {
        let _gpu_guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (tx, _rx) = mpsc::channel();
        let win = OverlayWindow::create(tx, Theme::MAX_CANVAS_W, Theme::MAX_CANVAS_H)
            .expect("create overlay window");
        let (w, h) = win.size_px();
        let dpi = win.dpi_scale();

        let mut renderer = Renderer::new(win.hwnd(), w, h, dpi).expect("create renderer");

        // Upload a 4x4 premultiplied BGRA bitmap for both album art and a shelf card.
        let bgra = vec![180u8; 4 * 4 * 4];
        renderer.upload_rgba_bitmap("art-key", 4, 4, &bgra);
        // Invalid/truncated upload is safely ignored without panicking.
        renderer.upload_rgba_bitmap("bad", 4, 4, &[0u8; 4]);

        // Compact phase with media + stats.
        let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        state.handle_event(
            AppEvent::MediaUpdated(MediaState {
                title: "Midnight City".to_string(),
                artist: "M83".to_string(),
                source_app: "Spotify".to_string(),
                is_playing: true,
                has_session: true,
                thumbnail_key: Some("art-key".to_string()),
            }),
            0,
        );
        state.handle_event(
            AppEvent::StatsUpdated(StatsState {
                cpu_percent: 42.0,
                ram_percent: 93.0,
                ram_used_gb: 7.4,
                ram_total_gb: 8.0,
                battery_percent: Some(15),
                is_charging: false,
                clock_text: "14:25".to_string(),
                date_text: "Tue, Dec 22".to_string(),
            }),
            0,
        );
        let compact_outline = NotchOutline::from_progress(Theme::MAX_CANVAS_W, 0.0, 1.0);
        let compact_layout = compute_layout(&state, &compact_outline, 1.0);
        renderer
            .render(&state, &compact_outline, &compact_layout)
            .expect("render compact");

        // Expanded empty shelf with drag hover.
        state.handle_event(AppEvent::DragEnter, 10);
        let expanded_outline = NotchOutline::from_progress(Theme::MAX_CANVAS_W, 1.0, 1.0);
        let empty_shelf_layout = compute_layout(&state, &expanded_outline, 1.0);
        renderer.set_hovered(Some(HitTarget::ShelfSelect));
        renderer
            .render(&state, &expanded_outline, &empty_shelf_layout)
            .expect("render empty shelf");

        // Expanded populated shelf (partially scrolled) with hovered remove & clear buttons.
        let mut shelf_state = NotchState::fixture_expanded_shelf_with_25_long_unicode_items();
        shelf_state.shelf_scroll_y = 22.0;
        let first_key = shelf_state.shelf().entries()[0]
            .path
            .to_string_lossy()
            .into_owned();
        renderer.upload_rgba_bitmap(&first_key, 4, 4, &bgra);
        let shelf_layout = compute_layout(&shelf_state, &expanded_outline, 1.0);
        renderer.set_hovered(Some(HitTarget::ShelfCardRemove(1)));
        renderer
            .render(&shelf_state, &expanded_outline, &shelf_layout)
            .expect("render scrolled shelf");
        renderer.set_hovered(Some(HitTarget::ShelfClear));
        renderer
            .render(&shelf_state, &expanded_outline, &shelf_layout)
            .expect("render clear hover");

        // Music tab with album art and resize.
        state.handle_event(AppEvent::SelectTab(ActiveTab::Music), 20);
        let music_layout = compute_layout(&state, &expanded_outline, 1.0);
        renderer.set_hovered(Some(HitTarget::MediaPlayPause));
        renderer
            .render(&state, &expanded_outline, &music_layout)
            .expect("render music");

        // Stats tab (low battery + high RAM red meter).
        state.handle_event(AppEvent::SelectTab(ActiveTab::Stats), 30);
        let stats_layout = compute_layout(&state, &expanded_outline, 1.0);
        renderer.set_hovered(None);
        renderer
            .render(&state, &expanded_outline, &stats_layout)
            .expect("render stats");

        // Resize and render hidden clear frame.
        renderer
            .resize(w + 20, h + 10, dpi)
            .expect("resize renderer");
        state.handle_event(AppEvent::FullscreenChanged(true), 40);
        let hidden_layout = compute_layout(&state, &compact_outline, 1.0);
        renderer
            .render(&state, &compact_outline, &hidden_layout)
            .expect("render hidden");
    }

    #[test]
    fn icon_cache_enforces_total_byte_budget_and_rejects_oversized_bitmaps() {
        let mut tracker = IconCacheTracker::with_byte_budget(64, 100);
        assert!(tracker.record("a", 60).is_empty());
        assert_eq!(tracker.total_bytes(), 60);
        // Oversized single entry (> max_bytes) is rejected without mutating existing cache.
        assert!(tracker.record("huge", 120).is_empty());
        assert!(!tracker.contains("huge"));
        assert!(tracker.contains("a"));
        assert_eq!(tracker.total_bytes(), 60);

        // Inserting b (50) evicts oldest a (60) so total stays <= 100.
        assert_eq!(tracker.record("b", 50), vec!["a".to_string()]);
        assert!(!tracker.contains("a"));
        assert!(tracker.contains("b"));
        assert_eq!(tracker.total_bytes(), 50);

        // Replacing b with smaller size releases difference before checking budget.
        assert!(tracker.record("b", 30).is_empty());
        assert_eq!(tracker.total_bytes(), 30);
        assert!(tracker.record("c", 70).is_empty());
        assert_eq!(tracker.total_bytes(), 100);

        // Explicit removal decrements accounted bytes.
        assert!(tracker.remove("b"));
        assert!(!tracker.remove("b"));
        assert_eq!(tracker.total_bytes(), 70);

        // validate_bitmap_upload rejects zero, > 1024px dimension, overflow, and truncated buffers.
        assert_eq!(validate_bitmap_upload(0, 16, 1024), None);
        assert_eq!(validate_bitmap_upload(1025, 16, 1025 * 16 * 4), None);
        assert_eq!(validate_bitmap_upload(u32::MAX, 2, usize::MAX), None);
        assert_eq!(validate_bitmap_upload(4, 4, 63), None);
        assert_eq!(validate_bitmap_upload(4, 4, 64), Some(64));
        assert_eq!(
            validate_bitmap_upload(
                MAX_SINGLE_BITMAP_DIM,
                MAX_SINGLE_BITMAP_DIM,
                MAX_SINGLE_BITMAP_BYTES
            ),
            Some(MAX_SINGLE_BITMAP_BYTES)
        );
    }

    #[test]
    fn renderer_uses_grayscale_text_aa_and_recovers_missing_target_on_resize_and_render() {
        let _gpu_guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (tx, _rx) = mpsc::channel();
        let win = OverlayWindow::create(tx, Theme::MAX_CANVAS_W, Theme::MAX_CANVAS_H)
            .expect("create overlay window");
        let (w, h) = win.size_px();
        let dpi = win.dpi_scale();

        let mut renderer = Renderer::new(win.hwnd(), w, h, dpi).expect("create renderer");
        let aa_mode = unsafe {
            renderer
                .gpu
                .as_ref()
                .expect("gpu initialized")
                .d2d_context
                .GetTextAntialiasMode()
        };
        assert_eq!(aa_mode, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

        let state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        let outline = NotchOutline::from_progress(Theme::MAX_CANVAS_W, 0.0, 1.0);
        let layout = compute_layout(&state, &outline, 1.0);

        // Simulate a prior non-device-lost resize failure that left target_bitmap = None.
        {
            let gpu = renderer.gpu.as_mut().expect("gpu initialized");
            unsafe {
                gpu.d2d_context.SetTarget(None);
            }
            gpu.target_bitmap = None;
        }
        // Calling resize with unchanged dimensions must still rebuild target_bitmap.
        renderer
            .resize(w, h, dpi)
            .expect("resize recovers missing target");
        assert!(renderer.gpu.as_ref().unwrap().target_bitmap.is_some());
        renderer
            .render(&state, &outline, &layout)
            .expect("render succeeds after resize recovery");

        // Verify render() also self-heals if target_bitmap is None.
        {
            let gpu = renderer.gpu.as_mut().expect("gpu initialized");
            unsafe {
                gpu.d2d_context.SetTarget(None);
            }
            gpu.target_bitmap = None;
        }
        renderer
            .render(&state, &outline, &layout)
            .expect("render recovers missing target");
        assert!(renderer.gpu.as_ref().unwrap().target_bitmap.is_some());

        // Verify ghost entries without CPU backup are pruned on clear_gpu_handles.
        let large_w = 512u32;
        let large_h = 512u32; // 1 MiB > MAX_RETAINED_BITMAP_BYTES (512 KiB), <= 4 MiB cap.
        let large_bgra = vec![0u8; (large_w * large_h * 4) as usize];
        let small_bgra = vec![128u8; 4 * 4 * 4];
        renderer.upload_rgba_bitmap("small-keep", 4, 4, &small_bgra);
        renderer.upload_rgba_bitmap("large-ghost", large_w, large_h, &large_bgra);
        assert!(renderer.bitmap_cache.entries.contains_key("small-keep"));
        assert!(renderer.bitmap_cache.entries.contains_key("large-ghost"));
        renderer.bitmap_cache.clear_gpu_handles();
        assert!(renderer.bitmap_cache.entries.contains_key("small-keep"));
        assert!(!renderer.bitmap_cache.entries.contains_key("large-ghost"));
        assert!(!renderer.bitmap_cache.tracker.contains("large-ghost"));
        assert_eq!(renderer.bitmap_cache.tracker.total_bytes(), 64 + 64);
    }

    #[test]
    fn bitmap_cache_remove_clears_entries_tracker_and_total_bytes() {
        let mut cache = BitmapCache::new(8, 1024);
        let entry_a = CachedBitmap {
            width: 4,
            height: 4,
            pixels: Some(vec![0u8; 64]),
            bitmap: None,
        };
        let entry_b = CachedBitmap {
            width: 4,
            height: 4,
            pixels: Some(vec![1u8; 64]),
            bitmap: None,
        };
        cache.entries.insert("media:thumb:1".to_string(), entry_a);
        cache.tracker.record("media:thumb:1", 128);
        cache.entries.insert("media:thumb:2".to_string(), entry_b);
        cache.tracker.record("media:thumb:2", 128);
        assert_eq!(cache.entries.len(), 2);
        assert_eq!(cache.tracker.len(), 2);
        assert_eq!(cache.tracker.total_bytes(), 256);

        assert!(!cache.remove(""));
        assert!(!cache.remove("media:thumb:missing"));
        assert_eq!(cache.tracker.total_bytes(), 256);

        assert!(cache.remove("media:thumb:1"));
        assert!(!cache.entries.contains_key("media:thumb:1"));
        assert!(!cache.tracker.contains("media:thumb:1"));
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.tracker.len(), 1);
        assert_eq!(cache.tracker.total_bytes(), 128);
        assert!(!cache.remove("media:thumb:1"));

        assert!(cache.remove("media:thumb:2"));
        assert!(cache.entries.is_empty());
        assert!(cache.tracker.is_empty());
        assert_eq!(cache.tracker.total_bytes(), 0);
    }
}
