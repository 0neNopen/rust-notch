const STIFFNESS: f32 = 280.0;
const DAMPING: f32 = 30.0;
const POS_EPSILON: f32 = 0.001;
const VEL_EPSILON: f32 = 0.005;
const MAX_DT_SECS: f32 = 0.05;
const MAX_SUBSTEP_SECS: f32 = 1.0 / 120.0;

/// Critically-tuned 1D spring animator for smooth notch expansion and collapse.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring1D {
    pub value: f32,
    pub target: f32,
    pub velocity: f32,
}

impl Spring1D {
    pub fn new(initial: f32) -> Self {
        Self {
            value: initial,
            target: initial,
            velocity: 0.0,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    /// Advances the spring by `dt_secs` (clamped and substepped for stability).
    /// Returns `true` while still animating, or `false` once settled.
    pub fn step(&mut self, dt_secs: f32) -> bool {
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }

        let mut remaining = if dt_secs.is_finite() {
            dt_secs.clamp(0.0, MAX_DT_SECS)
        } else {
            0.0
        };

        while remaining > 0.0 {
            let dt = remaining.min(MAX_SUBSTEP_SECS);
            let displacement = self.value - self.target;
            let acceleration = -STIFFNESS * displacement - DAMPING * self.velocity;
            self.velocity += acceleration * dt;
            self.value += self.velocity * dt;
            remaining -= dt;
        }

        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }

    pub fn is_settled(&self) -> bool {
        (self.target - self.value).abs() <= POS_EPSILON && self.velocity.abs() <= VEL_EPSILON
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_converges_and_reports_settled() {
        let mut s = Spring1D::new(0.0);
        s.set_target(1.0);
        for _ in 0..120 {
            s.step(1.0 / 60.0);
        }
        assert!(s.is_settled());
        assert!((s.value - 1.0).abs() < 0.01);
    }

    #[test]
    fn spring_clamps_large_dt_without_exploding() {
        let mut s = Spring1D::new(0.0);
        s.set_target(1.0);
        let moving = s.step(10.0);
        assert!(s.value.is_finite());
        assert!(s.velocity.is_finite());
        assert!(moving);
    }
}
