use crate::Revision;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command<'a> {
    Music {
        stem: &'a [u8],
        repeat: bool,
        fade_ms: u32,
    },
    StopMusic,
    FadeMusic(u32),
    HalfMusic,
    Voice {
        stem: &'a [u8],
        repeat: bool,
    },
    Effect {
        channel: u8,
        stem: &'a [u8],
        repeat: bool,
        fade_ms: u32,
    },
    StopEffect(u8),
    FadeEffect(u32),
    WaitVoice(u8),
    StopVoice(u8),
}

fn stem(payload: &[u8], size: u8) -> Option<&[u8]> {
    if payload.len() != usize::from(size) {
        return None;
    }
    let name = payload.strip_suffix(&[0]).unwrap_or(payload);
    (!name.is_empty()
        && name
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
    .then_some(name)
}

/// Takes exactly one record, including the variable-length name. The two
/// editions reuse the last two numbers for different native services.
pub fn decode(record: &[u8], revision: Revision) -> Option<Command<'_>> {
    use Command::*;
    use Revision::*;
    let effects = match revision {
        E1 => 9,
        E2 => 4,
    };
    let duration = || u32::from_le_bytes(record[4..8].try_into().unwrap());
    match *record {
        [
            op @ (0x22 | 0x27 | 0x28),
            8,
            channel,
            mode,
            0,
            0,
            0,
            len,
            ref name @ ..,
        ] => {
            let stem = stem(name, len)?;
            let repeat = mode == 1;
            match op {
                0x22 if channel == 0 => Some(Music {
                    stem,
                    repeat,
                    fade_ms: 0,
                }),
                0x27 if channel == 0 => Some(Voice { stem, repeat }),
                0x28 if channel < effects => Some(Effect {
                    channel,
                    stem,
                    repeat,
                    fade_ms: 0,
                }),
                _ => None,
            }
        }
        [0x23, 4, 0, 0] => Some(StopMusic),
        [0x24, 8, 0, _, _, _, _, _] => Some(FadeMusic(duration())),
        // Unlike 22 and 28, fade-in uses byte 2 for the loop flag.
        [
            op @ (0x25 | 0x2b),
            12,
            mode,
            0,
            _,
            _,
            _,
            _,
            len,
            0,
            0,
            0,
            ref name @ ..,
        ] => {
            let stem = stem(name, len)?;
            let fade_ms = duration();
            match op {
                0x25 => Some(Music {
                    stem,
                    repeat: mode == 1,
                    fade_ms,
                }),
                0x2b if revision == E2 && mode == 1 => Some(Effect {
                    channel: 1,
                    stem,
                    repeat: true,
                    fade_ms,
                }),
                _ => None,
            }
        }
        [0x26, 4, 0, 0] => Some(HalfMusic),
        // E2 addresses the second SE object directly, not the byte-2 index.
        [0x29, 4, channel, 0] if revision == E1 && channel < effects => Some(StopEffect(channel)),
        [0x29, 4, _, 0] if revision == E2 => Some(StopEffect(1)),
        [0x2a, 8, 0, _, _, _, _, _] if revision == E2 => Some(FadeEffect(duration())),
        [0x2a, 4, slot, 0] if revision == E1 && slot < 20 => Some(WaitVoice(slot)),
        [0x2b, 4, slot, 0] if revision == E1 && slot < 20 => Some(StopVoice(slot)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{Command::*, Revision::*, decode};

    #[test]
    fn shared_numbers_select_different_objects() {
        let stop = [0x29, 4, 3, 0];
        assert_eq!(decode(&stop, E1), Some(StopEffect(3)));
        assert_eq!(decode(&stop, E2), Some(StopEffect(1)));
        let wait = [0x2a, 4, 19, 0];
        assert_eq!(decode(&wait, E1), Some(WaitVoice(19)));
        assert_eq!(decode(&wait, E2), None);
        assert_eq!(decode(&[0x2b, 4, 20, 0], E1), None);
        let fade = [0x2a, 8, 0, 1, 0xe8, 3, 0, 0];
        assert_eq!(decode(&fade, E2), Some(FadeEffect(1000)));
        assert_eq!(decode(&fade, E1), None);
    }

    #[test]
    fn fade_name_is_counted_from_byte_eight() {
        let fade = [0x25, 12, 1, 0, 0xf4, 1, 0, 0, 2, 0, 0, 0, b'x', 0];
        assert_eq!(
            decode(&fade, E1),
            Some(Music {
                stem: b"x",
                repeat: true,
                fade_ms: 500
            })
        );
        for end in 0..fade.len() {
            assert_eq!(decode(&fade[..end], E2), None);
        }
    }

    #[test]
    fn channel_and_name_must_fit() {
        let mut effect = [0x28, 8, 8, 1, 0, 0, 0, 1, b'a'];
        assert_eq!(decode(&effect, E2), None);
        assert_eq!(
            decode(&effect, E1),
            Some(Effect {
                channel: 8,
                stem: b"a",
                repeat: true,
                fade_ms: 0
            })
        );
        effect[8] = b'/';
        assert_eq!(decode(&effect, E1), None);
    }
}
