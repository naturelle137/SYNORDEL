//! Quiet motion: short, eased, position and opacity only.

use core::time::Duration;

/// Length of every transition.
pub const TRANSITION: Duration = Duration::from_millis(140);

/// Value on its way to a target.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    from: f32,
    to: f32,
    start: Duration,
    moving: bool,
}

impl Motion {
    /// At rest.
    pub const fn at(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            start: Duration::ZERO,
            moving: false,
        }
    }

    pub const fn target(&self) -> f32 {
        self.to
    }

    /// Starts from where the value is now. Without motion it jumps.
    pub fn go(&mut self, to: f32, now: Duration, motion: bool) {
        if to == self.to {
            return;
        }
        *self = if motion {
            Self {
                from: self.value(now),
                to,
                start: now,
                moving: true,
            }
        } else {
            Self::at(to)
        };
    }

    pub fn value(&self, now: Duration) -> f32 {
        if !self.is_moving(now) {
            return self.to;
        }
        let elapsed = now.saturating_sub(self.start).as_secs_f32();
        self.from + (self.to - self.from) * ease(elapsed / TRANSITION.as_secs_f32())
    }

    pub fn is_moving(&self, now: Duration) -> bool {
        self.moving && now.saturating_sub(self.start) < TRANSITION
    }
}

/// Ease-out: fast start, soft arrival.
pub fn ease(t: f32) -> f32 {
    let rest = 1.0 - t.clamp(0.0, 1.0);
    1.0 - rest * rest * rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrives_and_turns_around_without_a_jump() {
        let ms = Duration::from_millis;
        let mut m = Motion::at(0.0);
        m.go(10.0, ms(1000), true);
        assert_eq!(m.value(ms(1000)), 0.0);
        let half = m.value(ms(1070));
        assert!(half > 5.0 && half < 10.0);
        m.go(0.0, ms(1070), true);
        assert_eq!(m.value(ms(1070)), half);
        assert_eq!(m.value(ms(1210)), 0.0);
        assert!(!m.is_moving(ms(1210)));
        m.go(4.0, ms(2000), false);
        assert_eq!(m.value(ms(2000)), 4.0);
    }
}
