//! How far the device has played, from the position it reports within the
//! ring.

/// Counts the bytes played since the start of the stream and the periods of
/// them that have been taken care of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Position {
    /// Last position the device has reported, within the ring.
    last: u32,
    total: u64,
    taken: u64,
}

impl Position {
    /// Takes over the position within a ring of `ring` bytes. Values outside
    /// of it are those of a broken device and change nothing. The device must
    /// be asked more often than once a ring.
    pub fn advance(&mut self, position: u32, ring: u32) {
        if position >= ring {
            return;
        }
        let step = (position + ring - self.last) % ring;
        self.last = position;
        self.total += u64::from(step);
    }

    /// Bytes played.
    pub fn total(&self) -> u64 {
        self.total
    }

    /// Numbers within the ring of the periods that have been played since the
    /// last call, oldest first. At most all `periods` of them.
    pub fn finished(&mut self, period: u32, periods: u32) -> impl Iterator<Item = u32> + use<> {
        let done = self.total / u64::from(period);
        let from = self.taken.max(done.saturating_sub(periods.into()));
        self.taken = done;
        (from..done).map(move |number| (number % u64::from(periods)) as u32)
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    fn finished(position: &mut Position) -> Vec<u32> {
        position.finished(100, 4).collect()
    }

    #[test]
    fn counts_over_the_end_of_the_ring() {
        let mut position = Position::default();
        position.advance(99, 400);
        assert_eq!(finished(&mut position), []);
        position.advance(250, 400);
        assert_eq!(finished(&mut position), [0, 1]);
        position.advance(10, 400);
        assert_eq!(position.total(), 410);
        assert_eq!(finished(&mut position), [2, 3]);
        assert_eq!(finished(&mut position), []);
        position.advance(300, 400);
        assert_eq!(finished(&mut position), [0, 1, 2]);
    }

    #[test]
    fn nonsense_of_a_device_changes_nothing() {
        let mut position = Position::default();
        position.advance(400, 400);
        position.advance(u32::MAX, 400);
        assert_eq!(position, Position::default());
    }

    #[test]
    fn after_a_long_time_each_period_is_named_once() {
        let mut position = Position {
            last: 0,
            total: 1000,
            taken: 0,
        };
        assert_eq!(finished(&mut position), [2, 3, 0, 1]);
    }
}
