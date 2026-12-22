/// Premultiplied-ready RGBA color in linear-safe normalized `0.0..=1.0` floats
/// so Direct2D (`D2D1_COLOR_F`) consumes tokens directly with zero conversion overhead.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorRgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl ColorRgba {
    pub const fn from_rgba8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
    }
}

/// Visual design tokens and logical DIP dimensions for `rust-notch`.
/// Strictly monochrome obsidian surface hierarchy with restrained semantic accents.
pub struct Theme;

impl Theme {
    // Fixed overlay canvas & animated silhouette dimensions (logical DIPs at scale = 1.0).
    pub const MAX_CANVAS_W: f32 = 560.0;
    pub const MAX_CANVAS_H: f32 = 240.0;
    pub const COMPACT_W: f32 = 290.0;
    pub const COMPACT_H: f32 = 34.0;
    pub const EXPANDED_W: f32 = 520.0;
    pub const EXPANDED_H: f32 = 210.0;

    // Corner radii (logical DIPs at scale = 1.0).
    pub const EAR_RADIUS: f32 = 12.0;
    pub const COMPACT_BOTTOM_RADIUS: f32 = 16.0;
    pub const BOTTOM_RADIUS: f32 = 20.0;
    pub const CARD_RADIUS: f32 = 12.0;
    pub const PILL_RADIUS: f32 = 8.0;

    // Hairline border and spacing tokens (logical DIPs at scale = 1.0).
    pub const HAIRLINE_WIDTH: f32 = 1.0;
    pub const PANEL_PAD_X: f32 = 14.0;
    pub const PANEL_PAD_TOP: f32 = 10.0;
    pub const PANEL_PAD_BOTTOM: f32 = 12.0;
    pub const HEADER_HEIGHT: f32 = 28.0;
    pub const HEADER_GAP: f32 = 6.0;
    pub const HEADER_BODY_GAP: f32 = 10.0;
    pub const BODY_GAP: f32 = 8.0;
    pub const COMPACT_PAD_X: f32 = 14.0;

    // Typography (no emoji icons in UI chrome; DirectWrite fallback order).
    pub const FONT_FAMILY_PRIMARY: &'static str = "Segoe UI Variable";
    pub const FONT_FAMILY_FALLBACK: &'static str = "Segoe UI";

    // Anti-AI-slop obsidian palette.
    pub const BG_OBSIDIAN: ColorRgba = ColorRgba::from_rgba8(0x09, 0x09, 0x0B, 0xFF);
    pub const SURFACE_CARD: ColorRgba = ColorRgba::from_rgba8(0x14, 0x14, 0x17, 0xFF);
    pub const SURFACE_HOVER: ColorRgba = ColorRgba::from_rgba8(0x1E, 0x1E, 0x23, 0xFF);
    pub const SURFACE_ACTIVE_PILL: ColorRgba = ColorRgba::from_rgba8(0x23, 0x23, 0x29, 0xFF);
    pub const BORDER_HAIRLINE: ColorRgba = ColorRgba::from_rgba8(0xFF, 0xFF, 0xFF, 0x14);
    pub const TEXT_PRIMARY: ColorRgba = ColorRgba::from_rgba8(0xF5, 0xF5, 0xF7, 0xFF);
    pub const TEXT_SECONDARY: ColorRgba = ColorRgba::from_rgba8(0x8E, 0x8E, 0x93, 0xFF);
    pub const TEXT_TERTIARY: ColorRgba = ColorRgba::from_rgba8(0x63, 0x63, 0x66, 0xFF);
    pub const ACCENT_GREEN: ColorRgba = ColorRgba::from_rgba8(0x30, 0xD1, 0x58, 0xFF);
    pub const ACCENT_RED: ColorRgba = ColorRgba::from_rgba8(0xFF, 0x45, 0x3A, 0xFF);
}
