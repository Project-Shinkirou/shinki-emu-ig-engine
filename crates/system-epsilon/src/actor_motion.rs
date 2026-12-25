//! E1 actor tracks (46FA40, 46FBD0, 4A1C90). Movement is asynchronous.
use crate::Revision;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    Linear,
    Ease,
    Bob,
    DoubleDip,
    Dip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Motion {
    curve: Curve,
    from: i16,
    to: i16,
    initial_alpha: u8,
    final_alpha: u8,
    duration_ms: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Start { slot: u8, motion: Motion },
    Stop { slot: u8 },
}

pub fn decode(record: &[u8], revision: Revision) -> Option<Command> {
    if revision != Revision::E1 {
        return None;
    }
    let &[tag, width, slot @ 0..=4, mode, ..] = record else {
        return None;
    };
    match (tag, width, record.len()) {
        (0x6f, 4, 4) => Some(Command::Stop { slot }),
        (0x6e, 20, 20) => {
            let curve = match mode {
                0 => Curve::Linear,
                1 => Curve::Ease,
                2 => Curve::Bob,
                3 => Curve::DoubleDip,
                4 => Curve::Dip,
                _ => return None,
            };
            let word = |i: usize| i16::from_le_bytes([record[i], record[i + 1]]);
            let duration_ms = i32::from_le_bytes(record[16..20].try_into().ok()?);
            if duration_ms <= 0 {
                return None;
            }
            // Both Y operands are stored but not consumed by the five draw paths.
            Some(Command::Start {
                slot,
                motion: Motion {
                    curve,
                    from: word(4),
                    to: word(8),
                    initial_alpha: word(12).try_into().ok()?,
                    final_alpha: word(14).try_into().ok()?,
                    duration_ms: duration_ms as u32,
                },
            })
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pose {
    pub x: i16,
    pub y: i16,
    pub alpha: u8,
    /// 4A24F9 passes the saved X directly, unlike the centered entry pass.
    pub left_aligned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Begin(i16),
    Draw(Pose),
    Commit(Pose),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Begin,
    Moving,
    Commit,
    Repeating,
}

#[derive(Clone, Copy, Debug)]
struct Track {
    motion: Motion,
    phase: Phase,
    ns: u64,
}

#[derive(Default)]
pub struct Tracks {
    tracks: [Option<Track>; 5],
    last_bob: bool,
}

impl Tracks {
    pub fn apply(&mut self, command: Command) -> Result<(), &'static str> {
        let slot = match command {
            Command::Start { slot, .. } | Command::Stop { slot } => slot,
        };
        let track = self
            .tracks
            .get_mut(usize::from(slot))
            .ok_or("invalid E1 motion slot")?;
        match command {
            Command::Start { motion, .. } => {
                self.last_bob = motion.curve == Curve::Bob;
                *track = Some(Track {
                    motion,
                    phase: Phase::Begin,
                    ns: 0,
                });
            }
            // 46FBEC reads the mode through the last 6E operand, not the 6F slot.
            Command::Stop { .. } if self.last_bob => *track = None,
            Command::Stop { .. } => {
                if let Some(track) = track
                    && track.phase != Phase::Repeating
                {
                    track.phase = Phase::Commit;
                }
            }
        }
        Ok(())
    }

    pub fn tick(&mut self, delta_ns: u64) -> [Option<Step>; 5] {
        std::array::from_fn(|i| {
            let track = self.tracks[i].as_mut()?;
            let m = track.motion;
            let mut pose = Pose {
                x: m.to,
                y: 0,
                alpha: m.final_alpha,
                left_aligned: false,
            };
            match track.phase {
                Phase::Begin => {
                    track.phase = Phase::Moving;
                    return Some(Step::Begin(m.to));
                }
                Phase::Commit => {
                    self.tracks[i] = None;
                    return Some(Step::Commit(pose));
                }
                Phase::Moving | Phase::Repeating => {}
            }
            track.ns = track.ns.saturating_add(delta_ns);
            let ms = (track.ns / 1_000_000) as i64;
            let duration = i64::from(m.duration_ms);
            let degrees = |span: i64| ms * span / duration;
            let sine = |angle: i64| (angle as f64).to_radians().sin();
            if m.curve == Curve::Bob {
                pose.y = (12.0 * sine(degrees(180))) as i16;
                if ms >= duration {
                    track.ns = 0;
                }
                if track.phase == Phase::Repeating {
                    pose.left_aligned = true;
                    pose.alpha = 255;
                    return Some(Step::Draw(pose));
                }
            }
            if ms >= duration {
                track.phase = if m.curve == Curve::Bob {
                    Phase::Repeating
                } else {
                    Phase::Commit
                };
                return Some(Step::Draw(pose));
            }
            let delta = m.to.wrapping_sub(m.from);
            pose.alpha = (i64::from(m.initial_alpha)
                + (i64::from(m.final_alpha) - i64::from(m.initial_alpha)) * ms / duration)
                as u8;
            match m.curve {
                Curve::Linear | Curve::Bob => {
                    pose.x = m
                        .from
                        .wrapping_add((i64::from(delta) * ms / duration) as i16);
                }
                Curve::Ease => {
                    let factor = (1.0 + 9.0 * sine(degrees(90))).log10();
                    pose.x = (f64::from(m.from) + f64::from(delta) * factor) as i32 as i16;
                }
                Curve::DoubleDip | Curve::Dip => {
                    let span = if m.curve == Curve::Dip { 180 } else { 360 };
                    pose.y = (16.0 * sine(degrees(span))).abs() as i16;
                }
            }
            Some(Step::Draw(pose))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECORD: [u8; 20] = [
        0x6e, 20, 4, 0, 10, 0, 1, 0, 246, 255, 2, 0, 255, 0, 0, 0, 100, 0, 0, 0,
    ];

    #[test]
    fn malformed_tracks_never_start() {
        assert_eq!(decode(&RECORD, Revision::E2), None);
        assert_eq!(decode(&RECORD[..19], Revision::E1), None);
        for (i, value) in [(2, 5), (3, 5), (13, 1), (16, 0), (19, 128)] {
            let mut bad = RECORD;
            bad[i] = value;
            assert_eq!(decode(&bad, Revision::E1), None);
        }
    }

    #[test]
    fn negative_travel_and_fade_commit_on_separate_tick() {
        let mut tracks = Tracks::default();
        tracks
            .apply(decode(&RECORD, Revision::E1).unwrap())
            .unwrap();
        assert_eq!(tracks.tick(100_000_000)[4], Some(Step::Begin(-10)));
        tracks.tick(500_000);
        let Some(Step::Draw(pose)) = tracks.tick(49_500_000)[4] else {
            panic!()
        };
        assert_eq!((pose.x, pose.y, pose.alpha), (0, 0, 128));
        assert!(matches!(
            tracks.tick(50_000_000)[4],
            Some(Step::Draw(Pose { alpha: 0, .. }))
        ));
        assert!(matches!(tracks.tick(0)[4], Some(Step::Commit(_))));
        assert_eq!(tracks.tick(0)[4], None);
    }

    #[test]
    fn repeating_bob_stops_without_committing() {
        let mut tracks = Tracks::default();
        let mut record = RECORD;
        record[3] = 2;
        tracks
            .apply(decode(&record, Revision::E1).unwrap())
            .unwrap();
        tracks.tick(0);
        tracks.tick(100_000_000);
        let Some(Step::Draw(pose)) = tracks.tick(50_000_000)[4] else {
            panic!()
        };
        assert_eq!((pose.y, pose.alpha, pose.left_aligned), (12, 255, true));
        tracks
            .apply(decode(&[0x6f, 4, 4, 0], Revision::E1).unwrap())
            .unwrap();
        assert_eq!(tracks.tick(1)[4], None);
    }
}
