//! System Omega: IGA v2 script sets and candidate Script.dll operations.
use ig_resources::{Archive, Layout};
use shinki_emu_sdk::resolve_game_file;
use std::{io, path::Path};

pub const FAMILY: &str = "system-omega";
pub const PLUGIN: &str = "shinki.emu.system-omega";
pub const NAME: &str = "System Omega";

pub fn identify(root: &Path, scripts: &Archive) -> io::Result<()> {
    if !matches!(scripts.layout(), Layout::IgaV2 { entries, s, has_start: true } if entries == s)
        || Archive::open(root, "system.iga")?
            .lookup(b"save_base.png")
            .is_none()
        || !Archive::open(root, "bgimage.iga")?
            .names()
            .any(|n| n.ends_with(b".bmp"))
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for plugin in ["plugin/Script.dll", "plugin/Himorogi.dll"] {
        let path = resolve_game_file(root, plugin).map_err(|_| io::ErrorKind::InvalidData)?;
        if !path.is_file() || path.metadata()?.len() == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(())
}

pub mod audio;
pub mod control;
pub mod credits;

// 10022940: the fourth script option is above the first three.
pub const CHOICE_ORIGINS: [(i32, i32); 4] = [(132, 186), (229, 264), (325, 342), (36, 108)];
pub mod motion;
pub mod opening;
pub mod save;
pub mod scene;
pub mod slots;
pub mod title;

// Script.dll initializes and serializes 0x100 consecutive dwords.
pub const REGISTER_COUNT: usize = 256;

// 10020165 reads +326E8; 1001A685 writes registers at +32558.
pub const LILY_REGISTER: u16 = ((0x326e8u32 - 0x32558) / 4) as u16;

pub fn lily_frame(value: i32) -> Option<u8> {
    const LIMITS: [u32; 9] = [32, 64, 96, 112, 143, 159, 191, 223, 255];
    LIMITS
        .iter()
        .position(|&limit| value as u32 <= limit)
        .map(|i| i as u8)
}

#[test]
fn lily_gauge_uses_inclusive_thresholds_and_retains_out_of_range() {
    assert_eq!(lily_frame(0), Some(0));
    for (i, limit) in [32, 64, 96, 112, 143, 159, 191, 223, 255]
        .into_iter()
        .enumerate()
    {
        assert_eq!(lily_frame(limit), Some(i as u8));
        assert_eq!(lily_frame(limit + 1), (i < 8).then_some(i as u8 + 1));
    }
    assert_eq!(lily_frame(-1), None);
}

// Script.dll clears four 128-byte records and four target offsets at 1C.
pub const CHOICE_LIMIT: usize = 4;

/// 10022940 centers the encoded label before converting it to wide text.
pub fn choice_text_x(bytes: u8) -> i32 {
    let center = if bytes.is_multiple_of(4) { 454 } else { 442 };
    center - 24 * i32::from(bytes / 4)
}

#[test]
fn choice_positions_use_encoded_byte_count() {
    assert_eq!(choice_text_x(2), 442);
    assert_eq!(choice_text_x(4), 430);
    assert_eq!(choice_text_x(6), 418);
    assert_eq!(choice_text_x(78), -14);
}

pub fn choice_length(length: u8, mode: u8) -> Option<usize> {
    (mode == 0 && length <= 128).then_some(usize::from(length))
}

pub fn wait_duration(mode: u16, ticks: u32) -> Option<u32> {
    (mode == 0 && ticks <= i32::MAX as u32).then_some(ticks)
}

pub fn lily_alpha(ms: u64) -> u8 {
    match ms {
        0..300 => (255 * ms / 300) as u8,
        300..800 => 255,
        800..1100 => 255 - (255 * (ms - 800) / 300) as u8,
        _ => 0,
    }
}

#[test]
fn lily_feedback_fades_holds_then_clears() {
    assert_eq!(
        [0, 150, 300, 799, 800, 950, 1100].map(lily_alpha),
        [0, 127, 255, 255, 255, 128, 0]
    );
}
