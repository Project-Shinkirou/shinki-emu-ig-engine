//! Epsilon native records. Inventory and previews do not establish resumability.
mod config;
mod record;
#[cfg(test)]
mod roundtrip;
mod transaction;

pub use config::Config;
pub use record::{Layer, Slot};
pub use transaction::commit;

use shinki_emu_sdk::resolve_game_file;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SaveInventory {
    pub config_bytes: Option<u64>,
    pub slot_bytes: BTreeMap<u32, u64>,
}

fn slot(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("savefile")?.strip_suffix(".sav")?;
    if !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let id = digits.parse::<u32>().ok()?;
    (format!("{id:02}") == digits).then_some(id)
}

pub fn inspect_saves(dir: &Path) -> io::Result<SaveInventory> {
    let mut result = SaveInventory::default();
    for entry in dir.read_dir()? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let id = slot(&lower);
        if lower != "config.dat" && id.is_none() {
            continue;
        }
        let path = resolve_game_file(dir, &name)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        let len = path.metadata()?.len();
        let old = match id {
            None => result.config_bytes.replace(len),
            Some(n) => result.slot_bytes.insert(n, len),
        };
        if old.is_some() {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(result)
}

const E1_SLOT_BYTES: u64 = 0x39a94;
const E2_SLOT_BYTES: u64 = 0x205778;

const NAME_BYTES: usize = 128;

fn slot_name(id: u32) -> io::Result<String> {
    if id >= 60 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(format!("savefile{id:02}.sav"))
}

fn slot_size(revision: crate::Revision) -> u64 {
    match revision {
        crate::Revision::E1 => E1_SLOT_BYTES,
        crate::Revision::E2 => E2_SLOT_BYTES,
    }
}

fn read_record(mut file: File, size: usize) -> io::Result<Vec<u8>> {
    if file.metadata()?.len() != size as u64 {
        return Err(invalid());
    }
    let mut bytes = vec![0; size];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

struct SlotOffsets {
    pc: u64,
    script: u64,
    registers: u64,
}

fn offsets(revision: crate::Revision) -> SlotOffsets {
    match revision {
        crate::Revision::E1 => SlotOffsets {
            pc: 0x7530,
            script: 0x8864,
            registers: 0x8c3c,
        },
        crate::Revision::E2 => SlotOffsets {
            pc: 0x1d4c00,
            script: 0x1d5185,
            registers: 0x1d5544,
        },
    }
}

/// Local calendar fields used by the slot list, with no assumed time zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotTime {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
}

fn open_slot(dir: &Path, id: u32, revision: crate::Revision) -> io::Result<File> {
    let bytes = slot_size(revision);
    let path = resolve_game_file(dir, &slot_name(id)?).map_err(|_| invalid())?;
    let file = File::open(path)?;
    if file.metadata()?.len() != bytes {
        return Err(invalid());
    }
    Ok(file)
}

/// The four bytes per pixel are returned unchanged, in stored row order.
pub struct SlotPreview {
    pub width: u32,
    pub height: u32,
    pub pixels: io::Take<File>,
}

pub fn slot_preview(dir: &Path, id: u32, revision: crate::Revision) -> io::Result<SlotPreview> {
    let file = open_slot(dir, id, revision)?;
    let (width, height) = match revision {
        crate::Revision::E1 => (100, 75),
        crate::Revision::E2 => (800, 600),
    };
    Ok(SlotPreview {
        width,
        height,
        pixels: file.take(u64::from(width * height * 4)),
    })
}

pub fn slot_time(dir: &Path, id: u32, revision: crate::Revision) -> io::Result<SlotTime> {
    let mut file = open_slot(dir, id, revision)?;
    // The slot menu reads five words. The final two bytes are unidentified.
    file.seek(SeekFrom::End(-12))?;
    let mut raw = [0; 10];
    file.read_exact(&mut raw)?;
    decode_time(&raw)
}

fn decode_time(raw: &[u8]) -> io::Result<SlotTime> {
    let [year, month, day, hour, minute] =
        std::array::from_fn(|i| u16::from_le_bytes([raw[2 * i], raw[2 * i + 1]]));
    let days = match month {
        2 if year % 400 == 0 || (year % 4 == 0 && year % 100 != 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return Err(invalid()),
    };
    if year == 0 || !(1..=days).contains(&day) || hour >= 24 || minute >= 60 {
        return Err(invalid());
    }
    Ok(SlotTime {
        year,
        month,
        day,
        hour,
        minute,
    })
}

pub fn slot_checkpoint<'a>(
    dir: &Path,
    id: u32,
    revision: crate::Revision,
    scripts: &'a ig_resources::Archive,
) -> io::Result<ig_resources::SlotCheckpoint<'a>> {
    if !matches!(scripts.layout(), ig_resources::Layout::PackDat { .. }) {
        return Err(invalid());
    }
    let mut file = open_slot(dir, id, revision)?;
    let offsets = offsets(revision);
    ig_resources::read_checkpoint(
        &mut file,
        scripts,
        offsets.pc,
        offsets.script,
        offsets.registers,
        revision.register_count(),
        NAME_BYTES,
    )
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_truncated_and_unknown_script_slots() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("ig-e2-slot-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("savefile00.sav");
        let mut file = File::create(&path).unwrap();
        let mut pack = [0u8; 65];
        pack[..8].copy_from_slice(b"PACKDAT.");
        pack[8] = 1;
        pack[12] = 1;
        pack[16..19].copy_from_slice(b"a.s");
        pack[48] = 64;
        pack[56] = 1;
        pack[60] = 1;
        std::fs::write(dir.join("script.dat"), pack).unwrap();
        let scripts = ig_resources::Archive::open(&dir, "script.dat").unwrap();
        let e2 = crate::Revision::E2;
        file.seek(SeekFrom::Start(0x1d5185)).unwrap();
        file.write_all(b"A.S\0").unwrap();
        assert!(slot_checkpoint(&dir, 0, e2, &scripts).is_err());
        file.set_len(E2_SLOT_BYTES).unwrap();
        assert_eq!(
            slot_checkpoint(&dir, 0, e2, &scripts).unwrap().script,
            b"a.s"
        );
        file.seek(SeekFrom::Start(0x1d5185)).unwrap();
        file.write_all(b"B.S\0").unwrap();
        assert!(slot_checkpoint(&dir, 0, e2, &scripts).is_err());
        assert!(slot_time(&dir, 0, crate::Revision::E1).is_err());
        assert!(slot_time(&dir, 0, crate::Revision::E2).is_err());
        for (revision, size) in [
            (crate::Revision::E1, E1_SLOT_BYTES),
            (crate::Revision::E2, E2_SLOT_BYTES),
        ] {
            file.set_len(size).unwrap();
            let expected = match revision {
                crate::Revision::E1 => 0x7530,
                crate::Revision::E2 => 0x1d4c00,
            };
            let (script, registers, count) = match revision {
                crate::Revision::E1 => (0x8864, 0x8c3c, 256),
                crate::Revision::E2 => (0x1d5185, 0x1d5544, 128),
            };
            file.seek(SeekFrom::Start(script)).unwrap();
            file.write_all(b"a.s\0").unwrap();
            file.seek(SeekFrom::Start(registers + (count - 1) * 4))
                .unwrap();
            file.write_all(&(-37i32).to_le_bytes()).unwrap();
            file.seek(SeekFrom::Start(expected)).unwrap();
            file.write_all(&0x01020304u32.to_le_bytes()).unwrap();
            let checkpoint = slot_checkpoint(&dir, 0, revision, &scripts).unwrap();
            assert_eq!(checkpoint.pc, 0x01020304);
            assert_eq!(checkpoint.registers.len(), count as usize);
            assert_eq!(checkpoint.registers.last(), Some(&-37));
            file.seek(SeekFrom::Start(expected - 4)).unwrap();
            file.write_all(&[1, 2, 3, 4, 5]).unwrap();
            let mut preview = slot_preview(&dir, 0, revision).unwrap();
            assert_eq!(u64::from(preview.width * preview.height * 4), expected);
            let mut prefix = preview.pixels.by_ref().take(expected - 4);
            assert_eq!(
                io::copy(&mut prefix, &mut io::sink()).unwrap(),
                expected - 4
            );
            let mut last = Vec::new();
            preview.pixels.read_to_end(&mut last).unwrap();
            assert_eq!(last, [1, 2, 3, 4]);
            for (year, valid) in [(2000u16, true), (1900, false), (2024, true), (2025, false)] {
                file.seek(SeekFrom::End(-12)).unwrap();
                for word in [year, 2, 29, 23, 59, 0xabcd] {
                    file.write_all(&word.to_le_bytes()).unwrap();
                }
                let parsed = slot_time(&dir, 0, revision);
                if valid {
                    assert_eq!(
                        parsed.unwrap(),
                        SlotTime {
                            year,
                            month: 2,
                            day: 29,
                            hour: 23,
                            minute: 59
                        }
                    );
                } else {
                    assert_eq!(parsed.unwrap_err().kind(), io::ErrorKind::InvalidData);
                }
            }
        }
        drop((file, scripts));
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(dir.join("script.dat")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    #[ignore = "requires E2 save samples"]
    fn local_samples_e2_slots() {
        let root = std::path::PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap())
            .join("恋狱 ～月狂病～");
        let scripts = ig_resources::Archive::open(&root, "script.dat").unwrap();
        let dir = root.join("save");
        let config = Config::load(&dir, crate::Revision::E2).unwrap();
        assert!(config.as_bytes() == std::fs::read(dir.join("Config.dat")).unwrap());
        assert_eq!(
            (0..60_000).filter(|&i| config.read(i).unwrap()).count(),
            19_062
        );
        for id in (0..40).chain(50..60) {
            let checkpoint = slot_checkpoint(&dir, id, crate::Revision::E2, &scripts).unwrap();
            assert!(u64::from(checkpoint.pc) < scripts.stored_size(checkpoint.script).unwrap());
            assert_eq!(checkpoint.registers.len(), 128);
            let slot = Slot::load(&dir, crate::Revision::E2, id).unwrap();
            assert!(slot.as_bytes() == std::fs::read(dir.join(slot_name(id).unwrap())).unwrap());
            assert_eq!(
                slot.timestamp(),
                slot_time(&dir, id, crate::Revision::E2).unwrap()
            );
            assert!(slot.script().eq_ignore_ascii_case(checkpoint.script));
            assert_eq!(slot.pc(), checkpoint.pc);
            assert!(slot.registers().eq(checkpoint.registers));
            let preview = slot_preview(&dir, id, crate::Revision::E2).unwrap();
            assert_eq!(preview.pixels.limit(), 0x1d4c00);
        }
    }

    #[test]
    fn observed_names() {
        assert_eq!(slot("savefile00.sav"), Some(0));
        assert_eq!(slot("savefile59.sav"), Some(59));
        for bad in [
            "savefile0.sav",
            "savefile000.sav",
            "savefile-1.sav",
            "savefile00.sav.bak",
            "savefile4294967296.sav",
        ] {
            assert_eq!(slot(bad), None)
        }
    }
    #[test]
    fn sparse() {
        let dir = std::env::temp_dir().join(format!("ig-sparse-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let names = [
            "Config.dat",
            "savefile00.sav",
            "savefile59.sav",
            "savefile50.sav.bak",
        ];
        for name in names {
            std::fs::write(dir.join(name), [0; 16]).unwrap()
        }
        let inv = inspect_saves(&dir).unwrap();
        for name in names {
            std::fs::remove_file(dir.join(name)).unwrap()
        }
        std::fs::remove_dir(dir).unwrap();
        assert_eq!(inv.config_bytes, Some(16));
        assert_eq!(inv.slot_bytes, BTreeMap::from([(0, 16), (59, 16)]));
    }
}
