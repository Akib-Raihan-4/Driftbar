//! Springs and easing. A spring can be retargeted at any moment and carries its
//! velocity over, so an interrupted movement never jumps.

#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub x: f32,
    pub v: f32,
}

/// (stiffness, damping) pairs.
pub const SNAPPY: (f32, f32) = (560.0, 42.0);
pub const BOUNCY: (f32, f32) = (430.0, 23.0);
pub const SOFT: (f32, f32) = (260.0, 30.0);

impl Spring {
    pub const fn new(x: f32) -> Spring {
        Spring { x, v: 0.0 }
    }

    /// Moves toward `target`; returns true while still moving.
    pub fn step(&mut self, target: f32, dt: f32, (k, c): (f32, f32), eps: f32) -> bool {
        let mut left = dt;
        while left > 0.0 {
            let h = left.min(0.004);
            let a = k * (target - self.x) - c * self.v;
            self.v += a * h;
            self.x += self.v * h;
            left -= h;
        }
        if (target - self.x).abs() < eps && self.v.abs() < eps * 20.0 {
            self.x = target;
            self.v = 0.0;
            false
        } else {
            true
        }
    }

    pub fn snap(&mut self, x: f32) {
        self.x = x;
        self.v = 0.0;
    }
}

pub fn clamp01(t: f32) -> f32 {
    t.clamp(0.0, 1.0)
}

pub fn ease_out_cubic(t: f32) -> f32 {
    let t = clamp01(t);
    1.0 - (1.0 - t).powi(3)
}

pub fn ease_out_back(t: f32) -> f32 {
    let t = clamp01(t);
    let c1 = 1.55;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_settles() {
        let mut s = Spring::new(0.0);
        let mut frames = 0;
        while s.step(100.0, 1.0 / 60.0, SNAPPY, 0.05) {
            frames += 1;
            assert!(frames < 300);
        }
        assert_eq!(s.x, 100.0);
    }

    #[test]
    fn bouncy_overshoots() {
        let mut s = Spring::new(0.0);
        let mut max: f32 = 0.0;
        for _ in 0..120 {
            s.step(1.0, 1.0 / 60.0, BOUNCY, 0.001);
            max = max.max(s.x);
        }
        assert!(max > 1.01);
    }

    #[test]
    fn easing_ends() {
        assert!((ease_out_back(1.0) - 1.0).abs() < 1e-5);
        assert!(ease_out_back(0.0).abs() < 1e-5);
        assert_eq!(ease_out_cubic(2.0), 1.0);
    }
}
