//! E2's five animated slots and positioned text (dispatch 0043D0CA).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command<'a> {
    AlphaStart {
        slot: u8,
        angle: u32,
        value: i16,
    },
    AlphaMotion {
        slot: u8,
        angle: u32,
        value: i16,
        ms: u32,
    },
    Motion {
        slot: u8,
        curve: u8,
        target: [i16; 8],
        ms: u32,
    },
    Text {
        x: i16,
        y: i16,
        bytes: &'a [u8],
    },
    Restore,
    Place {
        slot: u8,
        rects: [i16; 8],
        alpha: i16,
    },
    Fade {
        slot: u8,
        out: bool,
        ms: u32,
    },
    Tint {
        slot: u8,
        ms: u32,
        argb: [u8; 4],
    },
    Wait {
        slot: u8,
        ms: u32,
    },
    Reset,
    Start {
        slot: u8,
    },
    Stamp {
        slot: u8,
    },
}

// E1 471090/471890 use two additional dwords after the eight coordinates.
pub fn decode_e1(record: &[u8]) -> Option<Command<'_>> {
    let &[op, size, slot, mode, ref body @ ..] = record else {
        return None;
    };
    if record.len() != usize::from(size) || slot >= 5 {
        return None;
    }
    let word = |i| i16::from_le_bytes([body[i], body[i + 1]]);
    let dword = |i: usize| u32::from_le_bytes(body[i..i + 4].try_into().unwrap());
    let rects = || std::array::from_fn(|i| word(i * 2));
    Some(match (op, size, mode) {
        (0x42, 32, 0) if body[16..].iter().all(|&x| x == 0) => Command::Place {
            slot,
            rects: rects(),
            alpha: 0,
        },
        (0x3d, 32, 0 | 20) if dword(16) == 90 && dword(20) == 0 => Command::Motion {
            slot,
            curve: mode,
            target: rects(),
            ms: dword(24),
        },
        (0x55, 12, 0) if dword(0) <= 90 && (0..=255).contains(&word(4)) => Command::AlphaStart {
            slot,
            angle: dword(0),
            value: word(4),
        },
        (0x43, 16, 0) if dword(0) <= 90 && (0..=255).contains(&word(4)) => Command::AlphaMotion {
            slot,
            angle: dword(0),
            value: word(4),
            ms: dword(8),
        },
        (0x44, 12, 0) if dword(0) > 0 => Command::Tint {
            slot,
            ms: dword(0),
            argb: body[4..].try_into().ok()?,
        },
        (0x45, 8, 0) => Command::Wait { slot, ms: dword(0) },
        (0x46, 4, 0) if slot == 0 => Command::Reset,
        (0x47, 4, 0) => Command::Start { slot },
        (0x48, 4, 0) => Command::Stamp { slot },
        _ => return None,
    })
}

/// `record` includes the trailing bytes after 0x37's ten-byte header.
pub fn decode(record: &[u8]) -> Option<Command<'_>> {
    let &[op, size, slot, mode, ref body @ ..] = record else {
        return None;
    };
    if op == 0x37 {
        let [xl, xh, yl, yh, len, _, bytes @ ..] = body else {
            return None;
        };
        if size != 10 || bytes.len() != usize::from(*len) {
            return None;
        }
        // 43E920 advances over the entire payload. 450730 uses strlen;
        // bytes after the terminator are not necessarily zero in PACKDAT.
        let bytes = bytes.split(|&b| b == 0).next()?;
        return (!bytes.is_empty() && bytes.len().is_multiple_of(2)).then_some(Command::Text {
            x: i16::from_le_bytes([*xl, *xh]),
            y: i16::from_le_bytes([*yl, *yh]),
            bytes,
        });
    }
    if record.len() != usize::from(size) || (slot >= 5 && !matches!(op, 0x3a | 0x3f)) {
        return None;
    }
    let duration = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
    Some(match (op, size) {
        (0x36 | 0x3b, 24) => {
            // Destination x/y/w/h followed by source x/y/w/h, all signed words.
            let rects = std::array::from_fn(|i| i16::from_le_bytes([body[i * 2], body[i * 2 + 1]]));
            let tail = duration(&body[16..]);
            if op == 0x36 {
                Command::Motion {
                    slot,
                    curve: mode,
                    target: rects,
                    ms: tail,
                }
            } else {
                Command::Place {
                    slot,
                    rects,
                    alpha: tail as i16,
                }
            }
        }
        (0x3a, 4) => Command::Restore,
        (0x3c, 8) if mode <= 1 => Command::Fade {
            slot,
            out: mode == 1,
            ms: duration(body),
        },
        (0x3d, 12) => Command::Tint {
            slot,
            ms: duration(&body[..4]),
            argb: body[4..].try_into().ok()?,
        },
        (0x3e, 8) => Command::Wait {
            slot,
            ms: duration(body),
        },
        (0x3f, 4) => Command::Reset,
        (0x40, 4) => Command::Start { slot },
        (0x41, 4) => Command::Stamp { slot },
        _ => return None,
    })
}

impl<'a> Command<'a> {
    pub fn decode(record: &'a [u8]) -> Option<Self> {
        decode(record)
    }
}
