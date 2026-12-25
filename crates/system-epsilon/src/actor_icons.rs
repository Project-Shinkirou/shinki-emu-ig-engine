//! E1 46FCB0 / 46FDF0. The byte at +2 indexes five parallel arrays.
use crate::Revision;

pub const SLOTS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Show {
        slot: u8,
        mode: u8,
        x: i16,
        y: i16,
        width: i16,
        height: i16,
        duration_ms: u32,
    },
    Hide {
        slot: u8,
    },
}

impl Command {
    pub fn decode(revision: Revision, record: &[u8]) -> Option<Self> {
        if revision != Revision::E1 {
            return None;
        }
        let &[tag, len, slot, mode, ..] = record else {
            return None;
        };
        if usize::from(slot) >= SLOTS || usize::from(len) != record.len() {
            return None;
        }
        match (tag, len) {
            (0x6b, 4) => Some(Self::Hide { slot }),
            // Compressed jump table at 4A3974; mode 36 follows actor zero
            // and advances on a fixed clock, without dividing by duration.
            (0x6a, 16)
                if matches!(
                    mode,
                    0 | 1 | 5 | 6 | 10 | 11 | 15 | 20 | 25 | 30 | 35 | 36 | 40 | 45 | 50 | 55
                ) =>
            {
                let duration_ms = u32::from_le_bytes(record[12..].try_into().ok()?);
                if mode != 36 && !(1..=i32::MAX as u32).contains(&duration_ms) {
                    return None;
                }
                let word = |i: usize| i16::from_le_bytes([record[i], record[i + 1]]);
                Some(Self::Show {
                    slot,
                    mode,
                    x: word(4),
                    y: word(6),
                    width: word(8),
                    height: word(10),
                    duration_ms,
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_placement_and_sparse_modes() {
        let mut data = [0x6a, 16, 4, 1, 254, 255, 1, 0, 58, 0, 70, 0, 44, 1, 0, 0];
        assert_eq!(
            Command::decode(Revision::E1, &data),
            Some(Command::Show {
                slot: 4,
                mode: 1,
                x: -2,
                y: 1,
                width: 58,
                height: 70,
                duration_ms: 300,
            })
        );
        assert_eq!(Command::decode(Revision::E2, &data), None);
        assert_eq!(Command::decode(Revision::E1, &data[..15]), None);
        data[3] = 2;
        assert_eq!(Command::decode(Revision::E1, &data), None);
        data[3] = 55;
        data[12..].fill(0);
        assert_eq!(Command::decode(Revision::E1, &data), None);
        data[3] = 36;
        assert!(Command::decode(Revision::E1, &data).is_some());
        assert_eq!(Command::decode(Revision::E1, &[0x6b, 4, 5, 0]), None);
        assert_eq!(
            Command::decode(Revision::E1, &[0x6b, 4, 4, 0]),
            Some(Command::Hide { slot: 4 })
        );
    }
}
