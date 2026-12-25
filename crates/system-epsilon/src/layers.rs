//! Epsilon layer records. Slot numbers are native indices, not z order.
use crate::Revision;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command<'a> {
    Background {
        layer: u8,
        framed: bool,
        name: &'a [u8],
    },
    Restore {
        reload: bool,
    },
    Character {
        layer: u8,
        name: &'a [u8],
    },
    Place {
        layer: u8,
        cell: u8,
        center: i16,
        top: i16,
    },
    Present {
        effect: u8,
        duration: u32,
    },
    Pulse {
        effect: u8,
        duration: u32,
    },
    Shake {
        direction: u8,
        repeat: bool,
        amplitude: i16,
        period: u32,
    },
    Expression {
        layer: u8,
        cell: u8,
        duration: u32,
    },
    ClearPage,
    ActorMotion(crate::actor_motion::Command),
    ActorIcon(crate::actor_icons::Command),
    PageOverlay,
    Notify,
    HideDialogue,
    RotatePage(u32),
    StopShake,
    Allocate {
        layer: u8,
        width: u16,
        height: u16,
    },
    Fill {
        layer: u8,
        color: u32,
    },
    Tint {
        alpha: u8,
        rgb: [u8; 3],
    },
    Pan {
        layer: u8,
        curve: u8,
        blend: u8,
        from: [i16; 2],
        to: [i16; 2],
        duration: u32,
    },
    Copy {
        destination: u8,
        at: [i16; 2],
        source: u8,
        origin: [i16; 2],
        size: [i16; 2],
    },
    Preload {
        slot: u8,
        name: &'a [u8],
    },
}

pub fn decode(record: &[u8], revision: Revision) -> Option<Command<'_>> {
    let &[tag, width, layer, mode, ..] = record else {
        return None;
    };
    let e2 = revision == Revision::E2;
    let payload = revision.payload_length(record)?;
    if record.len() != usize::from(width) + payload {
        return None;
    }
    let name = || {
        let name = &record[4..];
        let name = name.strip_suffix(&[0]).unwrap_or(name);
        (!name.is_empty() && !name.contains(&0)).then_some(name)
    };
    let word = |i: usize| i16::from_le_bytes([record[i], record[i + 1]]);
    let pair = |i| [word(i), word(i + 2)];
    let dword = |i: usize| u32::from_le_bytes(record[i..i + 4].try_into().unwrap());
    let actor = if e2 {
        (2..=9).contains(&layer)
    } else {
        layer <= 4
    };
    Some(match tag {
        0x0f | 0x10 if layer == 1 || (e2 && tag == 0x0f && layer == 2) => Command::Background {
            layer,
            framed: tag == 0x10,
            name: name()?,
        },
        0x11 if layer == 0 && mode == 0 => Command::Restore {
            reload: !e2 && word(6) == 1,
        },
        0x12 if actor => Command::Character {
            layer,
            name: name()?,
        },
        0x13 if actor && (e2 && mode < 128 || mode == 0) => Command::Place {
            layer,
            cell: mode,
            center: word(4),
            top: word(6),
        },
        0x14 if mode == 0 => Command::Present {
            effect: layer,
            duration: dword(4),
        },
        0x15 if mode == 0 => Command::Pulse {
            effect: layer,
            duration: dword(4),
        },
        0x16 if layer <= 1 && mode == 0 => Command::Fill {
            layer,
            color: dword(4),
        },
        0x17 if e2 && layer == 0 && mode == 0 => Command::Tint {
            alpha: record[4],
            rgb: [record[5], record[6], record[7]],
        },
        0x18 if (1..=2).contains(&layer) && mode <= 4 && record[4] <= 3 => Command::Pan {
            layer,
            curve: mode,
            blend: record[4],
            from: pair(8),
            to: pair(12),
            duration: dword(16),
        },
        0x44 if e2 && actor && matches!(mode, 0 | 1 | 5 | 6) => Command::Expression {
            layer,
            cell: mode,
            duration: dword(4),
        },
        0x50 if !e2 && layer == 10 && mode == 0 && dword(4) == 0 => {
            Command::RotatePage(dword(8) % 360)
        }
        0x50 if !e2 && layer <= 7 && mode <= 1 && dword(8) != 0 => Command::Shake {
            direction: layer,
            repeat: mode != 0,
            amplitude: word(4),
            period: dword(8),
        },
        0x51 if !e2 && layer == 0 && mode == 0 && record[4] == 0 => Command::StopShake,
        0x41 if !e2 && layer == 0 && mode == 0 => Command::PageOverlay,
        0x7b if !e2 && layer == 1 => Command::Background {
            layer,
            framed: false,
            name: name()?,
        },
        0x3c if !e2 && layer < 5 => Command::Preload {
            slot: layer,
            name: name()?,
        },
        0x45 if e2 && layer == 0 && mode == 0 => Command::ClearPage,
        // 46 restores the page, 48 only the dialogue rectangle. Neither
        // modifies the scene underneath the separately composited text.
        0x46 | 0x48 if e2 && layer == 0 && mode == 0 => Command::HideDialogue,
        0x49 if e2 && layer <= 7 && mode <= 1 && dword(8) != 0 => Command::Shake {
            direction: layer,
            repeat: mode != 0,
            amplitude: word(4),
            period: dword(8),
        },
        0x4a if e2 && layer == 0 && mode == 0 && record[4] == 0 => Command::StopShake,
        0x1a if e2 && layer <= 2 && mode == 0 => {
            let [width, height] = pair(4);
            if width <= 0 || height <= 0 || i32::from(width) * i32::from(height) > 4096 * 4096 {
                return None;
            }
            Command::Allocate {
                layer,
                width: width as u16,
                height: height as u16,
            }
        }
        0x19 if e2 && layer <= 2 && record[8] <= 2 => Command::Copy {
            destination: layer,
            at: pair(4),
            source: record[8],
            origin: pair(12),
            size: pair(16),
        },
        0x35 if e2 && layer < 5 => Command::Preload {
            slot: layer,
            name: name()?,
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Revision::*;

    #[test]
    fn revision_changes_layer_bank_and_header_width() {
        let place = [0x13, 8, 0, 0, 250, 255, 8, 0];
        assert_eq!(
            decode(&place, E1),
            Some(Command::Place {
                layer: 0,
                cell: 0,
                center: -6,
                top: 8
            })
        );
        assert_eq!(decode(&place, E2), None);
        assert_eq!(decode(&[0x11, 4, 0, 0], E1), None);
        assert_eq!(
            decode(&[0x11, 8, 0, 0, 0, 0, 1, 0], E1),
            Some(Command::Restore { reload: true })
        );
        assert_eq!(decode(&[0x35, 4, 1, 2, 97], E2), None);
        assert_eq!(decode(&[0x35, 4, 0, 1], E1), None);
    }

    #[test]
    fn pan_preserves_negative_crops_and_full_clock() {
        let mut bytes = [
            0x18, 20, 2, 3, 1, 0, 0, 0, 255, 255, 0, 0, 0, 1, 0, 2, 0, 0, 1, 0,
        ];
        assert_eq!(
            decode(&bytes, E2),
            Some(Command::Pan {
                layer: 2,
                curve: 3,
                blend: 1,
                from: [-1, 0],
                to: [256, 512],
                duration: 65536,
            })
        );
        bytes[1] = 8;
        assert_eq!(decode(&bytes, E2), None);
    }
}

#[test]
fn allocate_rejects_empty_and_oversized_planes() {
    let mut bytes = [0x1a, 8, 1, 0, 0x20, 3, 0x58, 2];
    assert_eq!(
        decode(&bytes, Revision::E2),
        Some(Command::Allocate {
            layer: 1,
            width: 800,
            height: 600
        })
    );
    bytes[4..6].fill(0);
    assert!(decode(&bytes, Revision::E2).is_none());
    bytes[4..].copy_from_slice(&[0xff, 0x7f, 0xff, 0x7f]);
    assert!(decode(&bytes, Revision::E2).is_none());
}
