//! System Epsilon resource and instruction variants.
pub mod actor_icons;
pub mod actor_motion;
pub mod audio;
pub mod backlog;
pub mod control;
pub mod cursor;
pub mod e1_extras;
pub mod e1_settings;
pub mod e1_sidebar;
pub mod extras;
pub mod history;
pub mod inference;
pub mod layers;
pub mod map;
pub mod narration;
pub mod reveal;
pub mod save;
pub mod settings;
pub mod slots;
pub mod title;

use ig_resources::{Archive, Layout};
use std::{io, path::Path};

pub const FAMILY: &str = "system-epsilon";
pub const PLUGIN: &str = "shinki.emu.system-epsilon";
pub const NAME: &str = "System Epsilon";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Revision {
    E1,
    E2,
}

impl Revision {
    pub const fn register_count(self) -> usize {
        match self {
            Self::E1 => 256,
            Self::E2 => 128,
        }
    }

    pub const fn choice_limit(self) -> usize {
        match self {
            Self::E1 => 4,
            Self::E2 => 3,
        }
    }
}

// Unlike Omega, each label is allocated separately with one byte for NUL.
pub fn choice_length(length: u8, mode: u8) -> Option<usize> {
    (mode == 0).then_some(usize::from(length))
}

/// Structural candidates, not an assertion of language or patch priority.
pub fn identify(root: &Path, scripts: &Archive) -> io::Result<Revision> {
    let Layout::PackDat {
        scripts: count,
        tx,
        s,
    } = scripts.layout()
    else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    if s == 0 || tx + s != count || scripts.lookup(b"start.s").is_none() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let system = Archive::open(root, "system.dat")?;
    if system.lookup(b"sys_m_moji.bmp").is_none()
        || system.lookup(b"save_base.bmp").is_none()
        || !Archive::open(root, "bmp.dat")?
            .names()
            .any(|n| n.ends_with(b".bmp"))
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(if tx == 0 { Revision::E2 } else { Revision::E1 })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    Card(u8),
    Fill { layer: u8, color: u32 },
    Present { effect: u8, duration: u32 },
    Window(u8),
}

impl Revision {
    /// Layout knowledge is separate from execution. Unknown effects trap at their PC.
    pub fn payload_length(self, bytes: &[u8]) -> Option<usize> {
        let &[tag, width, _, extra, ..] = bytes else {
            return None;
        };
        Some(match (tag, width) {
            (0x01 | 0x03 | 0x1e | 0x21 | 0x26 | 0x29 | 0x40 | 0x41, 4)
            | (0x0c | 0x0e | 0x13..=0x16 | 0x24, 8)
            | (0x18, 20) => 0,
            (0x0f | 0x10 | 0x12, 4) => usize::from(extra),
            (0x27 | 0x28, 8) => usize::from(*bytes.get(7)?),
            (0x25, 12) => usize::from(*bytes.get(8)?),
            _ => match self {
                Self::E2 => match (tag, width) {
                    (0x11 | 0x2c..=0x2e | 0x38..=0x3a | 0x3f | 0x45..=0x48, 4)
                    | (0x4a, 5)
                    | (0x17 | 0x1a | 0x2a | 0x34 | 0x3c | 0x3e | 0x44, 8)
                    | (0x3d | 0x49, 12)
                    | (0x19, 20)
                    | (0x36 | 0x3b, 24) => 0,
                    (0x35, 4) => usize::from(extra),
                    (0x37, 10) | (0x2b, 12) => usize::from(*bytes.get(8)?),
                    _ => return None,
                },
                Self::E1 => match (tag, width) {
                    (
                        0x33
                        | 0x35
                        | 0x46..=0x48
                        | 0x4c
                        | 0x4e
                        | 0x59
                        | 0x5a
                        | 0x2a
                        | 0x2b
                        | 0x5c
                        | 0x5d
                        | 0x5f..=0x61
                        | 0x63..=0x68
                        | 0x6b..=0x6d
                        | 0x6f..=0x71
                        | 0x73
                        | 0x75..=0x7a,
                        4,
                    )
                    | (0x51, 5)
                    | (0x11 | 0x3b | 0x45 | 0x4d | 0x5b | 0x5e | 0x69 | 0x74, 8)
                    | (0x44 | 0x50 | 0x55, 12)
                    | (0x43 | 0x6a, 16)
                    | (0x6e, 20)
                    | (0x3d | 0x42, 32) => 0,
                    (0x3c | 0x7b, 4) => usize::from(extra),
                    _ => return None,
                },
            },
        })
    }
}
