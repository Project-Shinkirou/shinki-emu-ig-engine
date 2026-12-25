//! E1 4bc7b7 (CG), 4be512 (music), 4c1c8e (replay). The CG and
//! replay code uses one-based indices; Config and this API use zero-based rows.
use crate::extras::{section, table};
use ig_resources::Archive;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

const DATA: usize = 0x507000;
const CG: usize = 0x508194;
const MUSIC: usize = 0x50ed80;
const REPLAY: usize = 0x50ef88;
// File offset in this PE layout (.rdata raw offset == RVA).
const REPLAY_FLAGS: u64 = 0xfd900;
pub const ROWS: usize = 101;
pub const PAGE: usize = 12;
pub const PAGES: usize = ROWS.div_ceil(PAGE);

impl crate::save::Config {
    pub fn e1_gallery_page(&self) -> io::Result<usize> {
        if self.revision() != crate::Revision::E1 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let page = usize::from(self.as_bytes()[0x33]);
        if page >= PAGES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(page)
    }
    pub fn remember_e1_gallery_page(&mut self, page: usize) -> io::Result<()> {
        if self.revision() != crate::Revision::E1 || page >= PAGES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.raw_mut()[0x33] = page as u8;
        Ok(())
    }
}

#[test]
fn gallery_page_does_not_alias_first_choice_or_save_page() {
    use crate::{Revision, save::Config};
    let mut cfg = Config::initial(Revision::E1);
    cfg.set_choice(0, 0, true).unwrap();
    cfg.remember_e1_gallery_page(8).unwrap();
    assert_eq!(cfg.e1_gallery_page().unwrap(), 8);
    assert_eq!(cfg.as_bytes()[0x34], 1);
    assert!(cfg.remember_e1_gallery_page(9).is_err());
    assert_eq!(cfg.e1_gallery_page().unwrap(), 8);
    cfg.raw_mut()[0x33] = 255;
    assert!(cfg.e1_gallery_page().is_err());
    assert!(
        Config::initial(Revision::E2)
            .remember_e1_gallery_page(1)
            .is_err()
    );
}
pub const TRACKS: usize = 26;
pub const SCENES: usize = 12;
const COLUMNS: usize = 10;

#[derive(PartialEq, Eq)]
pub struct Catalog {
    rows: Vec<Vec<Vec<u8>>>,
    music: Vec<Vec<u8>>,
    scripts: Vec<Vec<u8>>,
    flags: [u8; SCENES],
}

impl Catalog {
    pub fn load(root: &Path) -> Result<Self, String> {
        Self::read(root).map_err(|e| format!("E1 extras catalog: {e}"))
    }

    fn read(root: &Path) -> io::Result<Self> {
        let bmp = Archive::open(root, "bmp.dat")?;
        let music = Archive::open(root, "bgm.dat")?;
        let scripts = Archive::open(root, "script.dat")?;
        let mut result = None;
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type()?.is_file()
                || !path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
            {
                continue;
            }
            let mut file = File::open(path)?;
            let Some(data) = section(file.try_clone()?, DATA, REPLAY + 4 * SCENES - DATA)? else {
                continue;
            };
            let mut flags = [0; SCENES];
            file.seek(SeekFrom::Start(REPLAY_FLAGS))?;
            file.read_exact(&mut flags)?;
            let Some(catalog) = Self::parse(&data, flags, &bmp, &music, &scripts) else {
                continue;
            };
            if result.as_ref().is_some_and(|old| old != &catalog) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "conflicting E1 tables",
                ));
            }
            result = Some(catalog);
        }
        result.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "missing or inconsistent E1 tables",
            )
        })
    }

    fn parse(
        data: &[u8],
        flags: [u8; SCENES],
        bmp: &Archive,
        bgm: &Archive,
        scripts: &Archive,
    ) -> Option<Self> {
        if flags.iter().any(|&f| !(1..=28).contains(&f)) {
            return None;
        }
        let rows = (0..ROWS)
            .map(|row| table(data, DATA, CG + row * COLUMNS * 4, COLUMNS, b".bmp", bmp))
            .collect::<Option<Vec<_>>>()?;
        let music = table(data, DATA, MUSIC, TRACKS, b".ogg", bgm)?;
        let scripts = table(data, DATA, REPLAY, SCENES, b".s", scripts)?;
        (music.len() == TRACKS && scripts.len() == SCENES).then_some(Self {
            rows,
            music,
            scripts,
            flags,
        })
    }

    /// First match in native row-major order, suitable for Config::set_gallery.
    pub fn binding(&self, name: &[u8]) -> Option<(usize, usize)> {
        let name = name.strip_suffix(&[0]).unwrap_or(name);
        self.rows.iter().enumerate().find_map(|(row, entries)| {
            entries
                .iter()
                .position(|entry| {
                    entry.eq_ignore_ascii_case(name)
                        || entry[..entry.len() - 4].eq_ignore_ascii_case(name)
                })
                .map(|column| (row, column))
        })
    }

    pub fn row(&self, index: usize) -> &[Vec<u8>] {
        &self.rows[index]
    }

    pub fn track(&self, index: usize) -> &[u8] {
        &self.music[index]
    }

    /// Replay additionally sets a volatile byte relative to game + 0x94c.
    pub fn scene(&self, index: usize) -> (&[u8], u8) {
        (&self.scripts[index], self.flags[index])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_variant_unlocks_first_matching_cell_only() {
        let catalog = Catalog {
            rows: vec![
                vec![b"first.bmp".to_vec(), b"side.bmp".to_vec()],
                vec![b"side.bmp".to_vec()],
            ],
            music: Vec::new(),
            scripts: Vec::new(),
            flags: [1; SCENES],
        };
        assert_eq!(catalog.binding(b"SIDE.BMP\0"), Some((0, 1)));
        assert_eq!(catalog.binding(b"Side"), Some((0, 1)));
        assert_eq!(catalog.binding(b"side2"), None);
    }
}
