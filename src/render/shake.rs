use std::sync::Arc;

// 443A00 sets the initial diagonal; 468810 samples whole degrees and
// restarts repeating cycles at the sampling tick, not the nominal deadline.
pub(super) struct Shake {
    direction: u8,
    repeat: bool,
    amplitude: i16,
    period: u32,
    elapsed: u64,
    phase: u16,
    clean: Arc<Vec<u8>>,
    generation: u64,
}

impl Shake {
    pub(super) fn new(direction: u8, repeat: bool, amplitude: i16, period: u32) -> Self {
        Self {
            direction,
            repeat,
            amplitude,
            period,
            elapsed: 0,
            phase: 0,
            clean: Arc::default(),
            generation: 0,
        }
    }

    pub(super) fn follow_overlay(&mut self, from: u64, to: u64) {
        if self.generation == from {
            self.generation = to;
        }
    }

    pub(super) fn stop(&mut self) {
        self.period = 0;
    }
    pub(super) fn tick(
        &mut self,
        delta: u64,
        generation: u64,
        current: Arc<Vec<u8>>,
    ) -> (Arc<Vec<u8>>, bool) {
        if self.generation != generation || self.clean.is_empty() {
            self.clean = current;
        }
        self.generation = generation.saturating_add(1);
        if self.period == 0 {
            return (self.clean.clone(), true);
        }
        self.elapsed = self.elapsed.saturating_add(delta);
        let mut ms = self.elapsed / 1_000_000;
        let wave = self.direction >= 6;
        if wave {
            // 4A3E30 / 468810 advance on scanline zero, including the ramp.
            self.phase = (self.phase + 4) % 360;
        } else if ms >= u64::from(self.period) {
            if self.repeat {
                self.elapsed = 0;
                ms = 0;
                self.phase ^= 1;
            } else {
                return (self.clean.clone(), true);
            }
        }
        let offset =
            |degree: u64| ((degree as f64).to_radians().sin() * f64::from(self.amplitude)) as i32;
        let value = if wave && ms >= u64::from(self.period) {
            i32::from(self.amplitude)
        } else {
            offset(ms * if wave { 180 } else { 360 } / u64::from(self.period))
        };
        let (dx, dy) = match self.direction {
            0 => (value, 0),
            1 => (0, value),
            2..=5 => (
                if matches!(self.direction, 2 | 5) ^ (self.phase != 0) {
                    value
                } else {
                    -value
                },
                value,
            ),
            _ => (0, 0),
        };
        if value == 0 {
            return (self.clean.clone(), false);
        }
        let mut output = self.clean.as_ref().clone();
        let ripple = |i: i32| {
            (((i + i32::from(self.phase)) as f64).to_radians().sin() * f64::from(value)) as i32
        };
        if self.direction == 7 {
            for x in 0..800 {
                let shift = ripple(x);
                for y in 0..600 {
                    if (0..600).contains(&(y + shift)) {
                        let from = ((y * 800 + x) * 4) as usize;
                        let to = (((y + shift) * 800 + x) * 4) as usize;
                        output[to..to + 4].copy_from_slice(&self.clean[from..from + 4]);
                    }
                }
            }
        } else {
            for y in 0..600 {
                if !(0..600).contains(&(y + dy)) {
                    continue;
                }
                let shift = if self.direction == 6 { ripple(y) } else { dx };
                if shift.abs() >= 800 {
                    continue;
                }
                let from = ((y * 800 + (-shift).max(0)) * 4) as usize;
                let to = (((y + dy) * 800 + shift.max(0)) * 4) as usize;
                let len = ((800 - shift.abs()) * 4) as usize;
                output[to..to + len].copy_from_slice(&self.clean[from..from + len]);
            }
        }
        (Arc::new(output), false)
    }
}

#[test]
fn diagonal_cycles_use_the_original_surface() {
    let mut clean = vec![0; 800 * 600 * 4];
    clean[(800 * 5 + 5) * 4] = 42;
    let mut shake = Shake::new(2, true, 2, 100);
    let (first, _) = shake.tick(25_000_000, 1, Arc::new(clean));
    assert_eq!(first[(800 * 7 + 7) * 4], 42);
    let (base, _) = shake.tick(75_000_000, 2, first);
    assert_eq!(base[(800 * 5 + 5) * 4], 42);
    let (second, _) = shake.tick(25_000_000, 3, base);
    assert_eq!(second[(800 * 7 + 3) * 4], 42);
}

#[test]
fn wave_ramp_displaces_each_scanline_and_keeps_phase_at_deadline() {
    for direction in [6, 7] {
        let mut pixels = vec![0; 800 * 600 * 4];
        let at = |axis: usize, offset: usize| {
            if direction == 6 {
                (axis * 800 + offset) * 4
            } else {
                (offset * 800 + axis) * 4
            }
        };
        for axis in [0, 86, 266, 82] {
            pixels[at(axis, 64)] = 77;
        }
        let mut shake = Shake::new(direction, false, 32, 100);
        let (first, done) = shake.tick(50_000_000, 1, Arc::new(pixels));
        assert!(!done);
        assert_eq!(first[at(0, 66)], 77);
        assert_eq!(first[at(86, 96)], 77);
        assert_eq!(first[at(266, 32)], 77);
        let (next, done) = shake.tick(50_000_000, 2, first);
        assert!(!done);
        assert_eq!(next[at(82, 96)], 77);
        shake.stop();
        let (clean, done) = shake.tick(0, 3, next);
        assert!(done);
        assert_eq!(clean[at(82, 64)], 77);
        assert_eq!(clean[at(82, 96)], 0);
    }
}
