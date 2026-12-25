//! Spring Script.dll 1001E1E0–1001EEF2. The effect bank at 104A7194
//! contains three objects, immediately followed by the voice at 104A71A0.
use crate::control::State;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command<'a> {
    FadeMusic(u32),
    StartMusic(&'a [u8], u32),
    Voice(&'a [u8]),
    StopVoice {
        force: bool,
    },
    Effect {
        channel: u8,
        stem: &'a [u8],
        repeat: bool,
        fade: u32,
    },
    StopEffect {
        channel: u8,
        fade: u32,
    },
}

pub fn payload(record: &[u8]) -> Option<usize> {
    match *record {
        [0x24 | 0x2c, 8, _, _, _, _, _, _, ..] | [0x29 | 0x2a, 4, _, _, ..] => Some(0),
        [0x25 | 0x2d, 12, _, _, _, _, _, _, len, 0, 0, 0, ..]
        | [0x27 | 0x28, 8, _, _, 0, 0, 0, len, ..] => Some(len.into()),
        _ => None,
    }
}

pub fn decode(record: &[u8]) -> Option<Command<'_>> {
    let size = payload(record)?;
    let raw = record.get(usize::from(record[1])..)?;
    if raw.len() != size {
        return None;
    }
    let stem = || {
        let s = raw.strip_suffix(&[0]).unwrap_or(raw);
        (!s.is_empty()
            && s.iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
        .then_some(s)
    };
    let ms = || u32::from_le_bytes(record[4..8].try_into().unwrap());
    let channel = record[2];
    Some(match (record[0], channel, record[3]) {
        (0x24, 0, 0) => Command::FadeMusic(ms()),
        (0x25, 0, 0 | 1) => Command::StartMusic(stem()?, ms()),
        (0x27, 0, 0) => Command::Voice(stem()?),
        (0x2a, force, 0) => Command::StopVoice { force: force != 0 },
        (op @ (0x28 | 0x2d), 0..=2, repeat @ 0..=1) => Command::Effect {
            channel,
            stem: stem()?,
            repeat: repeat == 1,
            fade: if op == 0x2d { ms() } else { 0 },
        },
        (op @ (0x29 | 0x2c), 0..=2, _) => Command::StopEffect {
            channel,
            fade: if op == 0x2c { ms() } else { 0 },
        },
        _ => return None,
    })
}

impl State {
    pub fn gains(&self, voice: &[u8]) -> [f32; 3] {
        const GROUPS: [&[u8]; 8] = [
            b"suo", b"may", b"rik", b"ich", b"rin", b"ner", b"yuz", b"dar",
        ];
        let slot = GROUPS
            .iter()
            .position(|p| voice.get(..3).is_some_and(|s| s.eq_ignore_ascii_case(p)))
            .unwrap_or(8);
        let percent = |offset: usize| {
            u32::from_le_bytes(self.config_bytes()[offset..offset + 4].try_into().unwrap()).min(100)
        };
        [
            percent(12) as f32 / 100.,
            percent(16) as f32 / 100.,
            (percent(20) * percent(24 + 4 * slot) / 100) as f32 / 100.,
        ]
    }
}

#[test]
fn fades_are_distinct_from_inline_lengths() {
    assert_eq!(
        decode(&[0x2d, 12, 2, 1, 244, 1, 0, 0, 2, 0, 0, 0, b'a', b'1']),
        Some(Command::Effect {
            channel: 2,
            repeat: true,
            stem: b"a1",
            fade: 500
        })
    );
    assert!(decode(&[0x29, 4, 3, 0]).is_none());
    assert!(decode(&[0x27, 8, 0, 0, 0, 0, 0, 3, b'a', b'b']).is_none());
    assert!(decode(&[0x28, 8, 1, 0, 0, 0, 0, 3, b'.', b'.', b'/']).is_none());
    assert_eq!(State::default().gains(b"suo123"), [0.3, 0.5, 0.25]);
}
