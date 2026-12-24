//! Observed Epsilon save filenames only. No payload decoding or writes.
use shinki_emu_sdk::resolve_game_file;
use std::{collections::BTreeMap, io, path::Path};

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

#[cfg(test)]
mod tests {
    use super::*;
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
