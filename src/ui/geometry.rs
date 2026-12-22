use crate::config::{MAX_SCALE, MIN_SCALE};
use crate::ui::theme::Theme;

/// Concave top-edge notch geometry in logical DIPs, flush with `y = 0`.
///
/// The visible body spans `[body_left, body_right]` horizontally and `[0, body_height]`
/// vertically, with outward concave Bezier ears spanning
/// `[body_left - ear_radius, body_right + ear_radius]` along the top edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotchOutline {
    pub canvas_w: f32,
    pub body_left: f32,
    pub body_right: f32,
    pub body_height: f32,
    pub ear_radius: f32,
    pub bottom_radius: f32,
}

impl NotchOutline {
    pub fn from_progress(canvas_w: f32, expand_t: f32, scale: f32) -> Self {
        let safe_canvas_w = if canvas_w.is_finite() {
            canvas_w.max(0.0)
        } else {
            0.0
        };
        let t = if expand_t.is_finite() {
            expand_t.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let safe_scale = if scale.is_finite() && scale > 0.0 {
            scale.clamp(MIN_SCALE, MAX_SCALE)
        } else {
            1.0
        };

        let ear_radius = (Theme::EAR_RADIUS * safe_scale).min(safe_canvas_w * 0.5);
        let max_body_w = (safe_canvas_w - 2.0 * ear_radius).max(0.0);
        let target_body_w = lerp(Theme::COMPACT_W, Theme::EXPANDED_W, t) * safe_scale;
        let body_w = target_body_w.min(max_body_w);
        let body_height = lerp(Theme::COMPACT_H, Theme::EXPANDED_H, t) * safe_scale;

        let target_bottom_r =
            lerp(Theme::COMPACT_BOTTOM_RADIUS, Theme::BOTTOM_RADIUS, t) * safe_scale;
        let max_bottom_r = (body_height - ear_radius).max(0.0).min(body_w * 0.5);
        let bottom_radius = target_bottom_r.min(max_bottom_r);

        let body_left = (safe_canvas_w - body_w) * 0.5;
        let body_right = body_left + body_w;

        Self {
            canvas_w: safe_canvas_w,
            body_left,
            body_right,
            body_height,
            ear_radius,
            bottom_radius,
        }
    }

    /// Returns pixel bounds `(left, top, right, bottom)` for `CreateRectRgn`,
    /// enclosing the full concave ear curves with a 1px anti-aliasing margin,
    /// anchored flush at `top = 0`, and clamped horizontally to `[0, canvas_w_px]`.
    pub fn outer_bounds_px(&self, dpi_scale: f32) -> (i32, i32, i32, i32) {
        let safe_dpi = if dpi_scale.is_finite() && dpi_scale > 0.0 {
            dpi_scale
        } else {
            1.0
        };
        let canvas_w_px = (self.canvas_w * safe_dpi).floor().max(0.0) as i32;
        let left_raw = ((self.body_left - self.ear_radius) * safe_dpi).floor() as i32 - 1;
        let right_raw = ((self.body_right + self.ear_radius) * safe_dpi).ceil() as i32 + 1;
        let left = left_raw.clamp(0, canvas_w_px);
        let right = right_raw.clamp(left, canvas_w_px);
        let bottom = if self.body_height <= 0.0 {
            0
        } else {
            (self.body_height * safe_dpi).ceil() as i32 + 1
        };
        (left, 0, right, bottom)
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::Theme;

    #[test]
    fn notch_outline_is_flush_top_and_centered_with_ears_inside_outer_bounds() {
        let o = NotchOutline::from_progress(560.0, 0.0, 1.0);
        let (l, t, r, b) = o.outer_bounds_px(1.25);
        assert_eq!(t, 0);
        assert!(l >= 0 && r <= (560.0 * 1.25) as i32);
        assert!(b > 0);
    }

    #[test]
    fn notch_outline_encloses_concave_ears_and_bottom_edge_with_aa_margin() {
        for scale in [0.85_f32, 1.0, 1.25, 1.5] {
            for expand_t in [0.0_f32, 0.5, 1.0] {
                let canvas_w = Theme::MAX_CANVAS_W * scale;
                let o = NotchOutline::from_progress(canvas_w, expand_t, scale);
                let center_delta = (o.body_left - (canvas_w - o.body_right)).abs();
                assert!(
                    center_delta < 0.01,
                    "not centered at scale={scale}, t={expand_t}: {o:?}"
                );
                assert!(o.body_left - o.ear_radius >= 0.0);
                assert!(o.body_right + o.ear_radius <= canvas_w);
                assert!(o.bottom_radius <= (o.body_height - o.ear_radius).max(0.0) + 0.001);
                assert!(o.bottom_radius <= (o.body_right - o.body_left) * 0.5 + 0.001);

                for dpi in [1.0_f32, 1.25, 1.5] {
                    let (l, t, r, b) = o.outer_bounds_px(dpi);
                    let canvas_w_px = (canvas_w * dpi).floor() as i32;
                    assert_eq!(t, 0);
                    assert!(l >= 0 && r <= canvas_w_px);
                    assert!(
                        (l as f32) <= (o.body_left - o.ear_radius) * dpi,
                        "left ear clipped at scale={scale}, t={expand_t}, dpi={dpi}"
                    );
                    assert!(
                        (r as f32) >= (o.body_right + o.ear_radius) * dpi,
                        "right ear clipped at scale={scale}, t={expand_t}, dpi={dpi}"
                    );
                    assert!(
                        (b as f32) >= o.body_height * dpi,
                        "bottom clipped at scale={scale}, t={expand_t}, dpi={dpi}"
                    );
                }
            }
        }
    }

    #[test]
    fn notch_outline_clamps_out_of_range_progress_and_non_finite_inputs() {
        let clamped_low = NotchOutline::from_progress(560.0, -5.0, 1.0);
        let zero = NotchOutline::from_progress(560.0, 0.0, 1.0);
        assert_eq!(clamped_low, zero);

        let clamped_high = NotchOutline::from_progress(560.0, 5.0, 1.0);
        let one = NotchOutline::from_progress(560.0, 1.0, 1.0);
        assert_eq!(clamped_high, one);

        let nan_outline = NotchOutline::from_progress(560.0, f32::NAN, f32::INFINITY);
        assert_eq!(nan_outline, zero);

        let (l, t, r, b) = nan_outline.outer_bounds_px(f32::NAN);
        assert_eq!(t, 0);
        assert!(l >= 0 && r <= 560 && b > 0);
    }

    #[test]
    fn notch_outline_constrains_body_when_canvas_is_narrow() {
        let o = NotchOutline::from_progress(200.0, 1.0, 1.0);
        assert!(o.body_left - o.ear_radius >= -0.001);
        assert!(o.body_right + o.ear_radius <= 200.001);
        let (l, t, r, b) = o.outer_bounds_px(1.0);
        assert_eq!(t, 0);
        assert!(l >= 0 && r <= 200 && b > 0);
    }
}
