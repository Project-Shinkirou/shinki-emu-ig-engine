use super::{invalid, read_record, resolve_game_file};
use crate::Revision;
use std::{fmt, fs::File, io, path::Path};

struct Layout {
    size: usize,
    choices: usize,
    globals: usize,
    gallery: usize,
    rows: usize,
    columns: usize,
    read: usize,
}

fn layout(revision: Revision) -> Layout {
    match revision {
        Revision::E1 => Layout {
            size: 0xf282,
            choices: 0x34,
            globals: 0x1c4,
            gallery: 0x1e2,
            // The match loop scans 101 rows, not the whole 1100-byte allocation.
            rows: 101,
            columns: 10,
            read: 0x62e,
        },
        Revision::E2 => Layout {
            size: 0xf646,
            choices: 0x26,
            globals: 0x152,
            gallery: 0x16e,
            rows: 200,
            columns: 12,
            read: 0xace,
        },
    }
}

#[derive(Clone)]
pub struct Config {
    revision: Revision,
    bytes: Vec<u8>,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

fn index(base: usize, count: usize, i: usize) -> io::Result<usize> {
    if i >= count {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(base + i)
}

impl Config {
    /// First-run values set by E1 41FC10 / E2 41A050 before reading Config.dat.
    pub fn initial(revision: Revision) -> Self {
        let mut bytes = vec![0; layout(revision).size];
        bytes[1] = 50;
        bytes[4..6].fill(50);
        match revision {
            Revision::E1 => {
                bytes[8..0x24].fill(50);
                bytes[0x2c] = 50;
                bytes[0x2e..=0x2f].fill(1);
                bytes[0x30] = 40;
            }
            Revision::E2 => {
                bytes[8..0x1a].fill(50);
                bytes[0x22] = 50;
            }
        }
        Self { revision, bytes }
    }

    pub fn parse(revision: Revision, bytes: Vec<u8>) -> io::Result<Self> {
        let l = layout(revision);
        if bytes.len() != l.size
            || bytes[l.choices..l.gallery + l.rows * l.columns]
                .iter()
                .any(|&v| v > 1)
            || bytes[l.read..l.read + 60_000].iter().any(|&v| v > 1)
        {
            return Err(invalid());
        }
        Ok(Self { revision, bytes })
    }

    pub fn load(dir: &Path, revision: Revision) -> io::Result<Self> {
        let path = resolve_game_file(dir, "Config.dat").map_err(|_| invalid())?;
        Self::from_file(File::open(path)?, revision)
    }

    pub(super) fn from_file(file: File, revision: Revision) -> io::Result<Self> {
        Self::parse(revision, read_record(file, layout(revision).size)?)
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn set_e1_page(&mut self, page: u8) -> io::Result<()> {
        if self.revision != Revision::E1 || page >= 6 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.bytes[0x31] = page;
        Ok(())
    }

    pub(crate) fn raw_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }

    fn global_offset(&self, bank: usize, i: usize) -> io::Result<usize> {
        let l = layout(self.revision);
        match bank {
            0 => index(l.globals, 20, i),
            1 => index(l.globals + 20, l.gallery - l.globals - 20, i),
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }

    pub fn global(&self, bank: usize, i: usize) -> io::Result<bool> {
        Ok(self.bytes[self.global_offset(bank, i)?] != 0)
    }

    pub fn set_global(&mut self, bank: usize, i: usize, value: bool) -> io::Result<()> {
        let offset = self.global_offset(bank, i)?;
        self.bytes[offset] = value.into();
        Ok(())
    }

    pub fn read(&self, i: usize) -> io::Result<bool> {
        Ok(self.bytes[index(layout(self.revision).read, 60_000, i)?] != 0)
    }

    pub fn set_read(&mut self, i: usize, value: bool) -> io::Result<()> {
        self.bytes[index(layout(self.revision).read, 60_000, i)?] = value.into();
        Ok(())
    }

    fn choice_offset(&self, group: usize, answer: usize) -> io::Result<usize> {
        let l = layout(self.revision);
        let width = self.revision.choice_limit();
        let row = index(0, (l.globals - l.choices) / width, group)?;
        index(l.choices + row * width, width, answer)
    }

    /// The group is the script operand. Rust answer 0 is native answer 1.
    pub fn choice(&self, group: usize, answer: usize) -> io::Result<bool> {
        Ok(self.bytes[self.choice_offset(group, answer)?] != 0)
    }

    /// Uses the same zero-based answer as `choice`.
    pub fn set_choice(&mut self, group: usize, answer: usize, value: bool) -> io::Result<()> {
        let offset = self.choice_offset(group, answer)?;
        self.bytes[offset] = value.into();
        Ok(())
    }

    fn gallery_offset(&self, row: usize, column: usize) -> io::Result<usize> {
        let l = layout(self.revision);
        index(
            l.gallery + index(0, l.rows, row)? * l.columns,
            l.columns,
            column,
        )
    }

    pub fn gallery(&self, row: usize, column: usize) -> io::Result<bool> {
        Ok(self.bytes[self.gallery_offset(row, column)?] != 0)
    }

    pub fn set_gallery(&mut self, row: usize, column: usize, value: bool) -> io::Result<()> {
        let offset = self.gallery_offset(row, column)?;
        self.bytes[offset] = value.into();
        Ok(())
    }
}
