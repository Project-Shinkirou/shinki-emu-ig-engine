//! Spring Script.dll 1001D780/1001D980, sampled by 100224B0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pose {
    xy: [i16; 2],
    scale: [i16; 2],
    alpha: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Shake {
        mode: u8,
        repeat: bool,
        amplitude: i16,
        period: u32,
    },
    StopShake,
    Start(u8, Pose, bool, i16, i16),
    End(u8, Pose, u8, u32),
    Play,
    Finish,
}
impl Command {
    pub fn decode(r: &[u8]) -> Option<Self> {
        match r {
            [
                0x50,
                12,
                mode @ 0..=7,
                repeat @ 0..=1,
                lo,
                hi,
                _,
                _,
                a,
                b,
                c,
                d,
            ] => {
                let period = u32::from_le_bytes([*a, *b, *c, *d]);
                return (period != 0).then_some(Self::Shake {
                    mode: *mode,
                    repeat: *repeat != 0,
                    amplitude: i16::from_le_bytes([*lo, *hi]),
                    period,
                });
            }
            [0x51, 5, _, _, _] => return Some(Self::StopShake),
            [0x74, 4, _, _] => return Some(Self::Play),
            [0x75, 4, _, _] => return Some(Self::Finish),
            [0x72, 20, 0, 0..=9, ..] | [0x73, 20, 0..=9, 0..=3, ..] if r.len() == 20 => {}
            _ => return None,
        }
        let word = |i: usize| i16::from_le_bytes([r[i], r[i + 1]]);
        let pose = Pose {
            xy: [word(4), word(6)],
            scale: [word(8), word(10)],
            alpha: u8::try_from(word(12)).ok()?,
        };
        if pose.scale.iter().any(|&v| v < 0) {
            return None;
        }
        if r[0] == 0x72 {
            Some(Self::Start(r[3], pose, word(14) != 0, word(16), word(18)))
        } else {
            let ms = u32::from_le_bytes(r[16..20].try_into().ok()?);
            (ms > 0 && word(14) == 0).then_some(Self::End(r[2], pose, r[3], ms))
        }
    }
}
#[derive(Default, Clone, Copy, Debug)]
struct Track {
    from: Option<Pose>,
    to: Option<Pose>,
    curve: u8,
    repeat: bool,
    loops: i16,
    angle: i16,
    duration: u32,
    start: Option<u64>,
    finished: bool,
    end_size: Option<[u32; 2]>,
}
#[derive(Debug)]
struct Shake {
    start: u64,
    period: u32,
    amplitude: i16,
    repeat: bool,
    wave: bool,
    phase: u16,
}

impl Shake {
    // 1002A9B0 samples once per draw; 1001FCA0 uses (-v,+v) even
    // for the wave modes, unlike Epsilon's scanline deformation.
    fn sample(&mut self, now: u64) -> Option<i32> {
        let elapsed = now.saturating_sub(self.start);
        let period = u64::from(self.period);
        let sine = |degrees: u64, amplitude: i16| {
            ((degrees as f64).to_radians().sin() * f64::from(amplitude)) as i16
        };
        if self.wave {
            let amplitude = if elapsed < period {
                sine(180 * elapsed / period, self.amplitude)
            } else {
                self.amplitude
            };
            self.phase = (self.phase + 4) % 360;
            Some(i32::from(sine(u64::from(self.phase), amplitude)))
        } else if elapsed < period {
            Some(i32::from(sine(360 * elapsed / period, self.amplitude)))
        } else if self.repeat {
            self.start = now;
            Some(0)
        } else {
            None
        }
    }
}

#[derive(Default, Debug)]
pub struct Motion([Track; 10], usize, [[u32; 2]; 10], Option<Shake>, i32);
impl Motion {
    pub fn offset(&self) -> (i32, i32) {
        (-self.4, self.4)
    }
    pub fn set_sizes(&mut self, sizes: [[u32; 2]; 10]) {
        self.2 = sizes;
    }
    pub fn clear(&mut self, index: usize) {
        self.0[index] = Track::default();
    }
    pub fn apply(&mut self, cmd: Command, now: u64) -> Result<(), &'static str> {
        match cmd {
            Command::Shake {
                mode,
                repeat,
                amplitude,
                period,
            } => {
                self.3 = Some(Shake {
                    start: now,
                    period,
                    amplitude,
                    repeat,
                    wave: matches!(mode, 6 | 7),
                    phase: 0,
                });
            }
            Command::StopShake => self.3 = None,
            Command::Start(i, p, repeat, loops, angle) => {
                self.1 = usize::from(i);
                self.0[usize::from(i)] = Track {
                    from: Some(p),
                    repeat,
                    loops,
                    angle,
                    ..Track::default()
                }
            }
            Command::End(i, p, curve, duration) => {
                let t = &mut self.0[usize::from(i)];
                if t.from.is_none() {
                    return Err("missing Omega motion origin");
                }
                t.to = Some(p);
                // 1001D980 queries the last 72 layer, not the 73 destination.
                t.end_size = (self.1 != usize::from(i)).then_some(self.2[self.1]);
                t.curve = curve;
                t.duration = duration;
            }
            Command::Play => {
                for t in &mut self.0 {
                    if t.from.is_some() && !t.finished {
                        if t.to.is_none() {
                            return Err("missing Omega motion destination");
                        }
                        t.start = Some(now);
                    }
                }
            }
            Command::Finish => {
                self.finish(true);
            }
        }
        Ok(())
    }
    /// 10020BC0: returns bitmask of actor slots whose completed motion ends at alpha 0.
    pub fn finish(&mut self, all: bool) -> u16 {
        let mut cleared = 0u16;
        for (i, t) in self.0.iter_mut().enumerate() {
            if t.start.is_some() && (all || !t.repeat) {
                t.finished = true;
                t.start = None;
                if t.to.is_some_and(|p| p.alpha == 0) {
                    cleared |= 1 << i;
                }
            }
        }
        cleared
    }
    pub fn tick(&mut self, now: u64) -> bool {
        let previous = self.4;
        self.4 = match self.3.as_mut().and_then(|shake| shake.sample(now)) {
            Some(value) => value,
            None => {
                self.3 = None;
                0
            }
        };
        let mut changed = previous != self.4;
        for t in &mut self.0 {
            let Some(start) = t.start else {
                continue;
            };
            changed = true;
            if now.saturating_sub(start) >= u64::from(t.duration) {
                if t.repeat || t.loops > 0 {
                    t.start = Some(now);
                    if !t.repeat {
                        t.loops -= 1;
                    }
                } else {
                    t.start = None;
                    t.finished = true;
                }
            }
        }
        changed
    }
    pub fn sample(
        &self,
        index: usize,
        now: u64,
        w: u32,
        h: u32,
    ) -> Option<(i32, i32, u32, u32, u8)> {
        let t = &self.0[index];
        let a = t.from?;
        let b = t.to?;
        let ms = if t.finished {
            t.duration
        } else {
            now.saturating_sub(t.start?).min(u64::from(t.duration)) as u32
        };
        let linear =
            |x: i32, y: i32| x + (i64::from(y - x) * i64::from(ms) / i64::from(t.duration)) as i32;
        let angle = (i64::from(ms) * i64::from(t.angle) / i64::from(t.duration)) as f64
            * std::f64::consts::PI
            / 180.;
        let f = match t.curve {
            0 => (angle.sin() * 9. + 1.).log10(),
            1 => angle.sin(),
            2 => angle.cos(),
            _ => 0.,
        };
        let mix = |x: i32, y: i32| {
            if t.finished {
                y
            } else if t.curve == 3 {
                linear(x, y)
            } else {
                (f64::from(x) + f64::from(y - x) * f) as i32
            }
        };
        let dim = |n: u32, i: usize| {
            mix(
                n as i32 * i32::from(a.scale[i]) / 100,
                t.end_size.map_or(n, |size| size[i]) as i32 * i32::from(b.scale[i]) / 100,
            )
            .max(0) as u32
        };
        Some((
            mix(a.xy[0].into(), b.xy[0].into()) - (w / 2) as i32,
            mix(a.xy[1].into(), b.xy[1].into()),
            dim(w, 0),
            dim(h, 1),
            linear(a.alpha.into(), b.alpha.into()) as u8,
        ))
    }
}

#[test]
fn linear_motion_keeps_native_half_width_anchor_and_repeats() {
    let mut m = Motion::default();
    let start = [
        0x72, 20, 0, 9, 50, 0, 0, 0, 100, 0, 100, 0, 255, 0, 0, 0, 1, 0, 90, 0,
    ];
    let end = [
        0x73, 20, 9, 3, 150, 0, 20, 0, 50, 0, 200, 0, 0, 0, 0, 0, 100, 0, 0, 0,
    ];
    assert!(m.apply(Command::decode(&end).unwrap(), 0).is_err());
    m.apply(Command::decode(&start).unwrap(), 0).unwrap();
    m.apply(Command::decode(&end).unwrap(), 0).unwrap();
    m.apply(Command::Play, 10).unwrap();
    assert_eq!(m.sample(9, 60, 100, 80), Some((50, 10, 75, 120, 128)));
    assert!(m.tick(110));
    assert_eq!(m.sample(9, 110, 100, 80), Some((0, 0, 100, 80, 255)));
    assert!(m.tick(210));
    assert_eq!(m.sample(9, 210, 100, 80), Some((100, 20, 50, 160, 0)));
    assert!(!m.tick(211));
    m.clear(9);
    assert_eq!(m.sample(9, 211, 100, 80), None);
}

#[test]
fn interleaved_motion_captures_last_origin_dimensions_at_definition() {
    let mut motion = Motion::default();
    let p = Pose {
        xy: [100, 40],
        scale: [100, 100],
        alpha: 255,
    };
    let mut sizes = [[0; 2]; 10];
    sizes[1] = [160, 80];
    motion.set_sizes(sizes);
    for i in [0, 1] {
        motion.apply(Command::Start(i, p, false, 0, 90), 0).unwrap();
    }
    for i in [0, 1] {
        motion.apply(Command::End(i, p, 3, 100), 0).unwrap();
    }
    motion.set_sizes([[0; 2]; 10]);
    motion.apply(Command::Play, 0).unwrap();
    assert_eq!(motion.sample(0, 50, 80, 40), Some((60, 40, 120, 60, 255)));
    motion.finish(true);
    assert_eq!(motion.sample(0, 50, 80, 40), Some((60, 40, 160, 80, 255)));
}

#[test]
fn shake_offsets_reset_on_stop_and_restart_from_the_sample_tick() {
    let mut m = Motion::default();
    let start = |mode, repeat| Command::Shake {
        mode,
        repeat,
        period: 100,
        amplitude: 32,
    };
    m.apply(start(5, true), 10).unwrap();
    assert!(m.tick(35));
    assert_eq!(m.offset(), (-32, 32));
    assert!(m.tick(122));
    assert_eq!(m.offset(), (0, 0));
    m.tick(197);
    assert_eq!(m.offset(), (32, -32));
    m.apply(Command::StopShake, 197).unwrap();
    assert!(m.tick(198));
    assert_eq!(m.offset(), (0, 0));
    m.apply(start(0, false), 200).unwrap();
    m.tick(225);
    assert!(m.tick(300));
    assert!(!m.tick(301));
    m.apply(start(6, false), 400).unwrap();
    m.tick(450);
    assert_eq!(m.offset(), (-2, 2));
    m.tick(500);
    assert_eq!(m.offset(), (-4, 4));
}
