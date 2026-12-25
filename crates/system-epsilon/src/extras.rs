//! E2's gallery order is not archive order. Read only the initialized data
//! section of the installed PE32; no loading, relocation or code execution.
use ig_resources::Archive;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

pub const ROWS: usize = 200;
pub const VARIANTS: usize = 12;
pub const TRACKS: usize = 23;
pub const SCENES: usize = 15;
const DATA: usize = 0x4c1000;
const CG: usize = 0x4c1f84;
const MUSIC: usize = 0x4cb994;
const REPLAY: usize = 0x4cbb5c;

#[derive(PartialEq, Eq)]
pub struct Catalog {
    rows: Vec<Vec<Vec<u8>>>,
    tracks: Vec<Vec<u8>>,
    scenes: Vec<Vec<u8>>,
    actors: Vec<(Vec<u8>, [i16; 4])>,
    icons: Vec<[[i32; 2]; 8]>,
}

fn word(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize
}

pub(crate) fn section(
    mut file: File,
    data_va: usize,
    min_size: usize,
) -> io::Result<Option<Vec<u8>>> {
    let mut dos = [0; 64];
    if file.metadata()?.len() < 64 {
        return Ok(None);
    }
    file.read_exact(&mut dos)?;
    let nt = word(&dos, 60);
    if &dos[..2] != b"MZ" || nt > 65536 || file.metadata()?.len() < (nt + 248) as u64 {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(nt as u64))?;
    let mut pe = [0; 248];
    file.read_exact(&mut pe)?;
    if &pe[..6] != b"PE\0\0\x4c\x01"
        || pe[7] != 0
        || pe[6] > 96
        || pe[20..22] != [224, 0]
        || pe[24..26] != [11, 1]
        || word(&pe, 52) != 0x400000
    {
        return Ok(None);
    }
    for _ in 0..pe[6] {
        let mut header = [0; 40];
        file.read_exact(&mut header)?;
        if &header[..8] != b".data\0\0\0" || word(&header, 12) != data_va - 0x400000 {
            continue;
        }
        let size = word(&header, 16);
        if !(min_size..=0x100000).contains(&size) {
            return Ok(None);
        }
        file.seek(SeekFrom::Start(word(&header, 20) as u64))?;
        let mut bytes = vec![0; size];
        file.read_exact(&mut bytes)?;
        return Ok(Some(bytes));
    }
    Ok(None)
}

pub(crate) fn table(
    data: &[u8],
    data_va: usize,
    address: usize,
    count: usize,
    suffix: &[u8],
    archive: &Archive,
) -> Option<Vec<Vec<u8>>> {
    let mut names = Vec::new();
    for i in 0..count {
        let at = address
            .checked_sub(data_va)?
            .checked_add(i.checked_mul(4)?)?;
        let pointer = u32::from_le_bytes(data.get(at..)?.get(..4)?.try_into().ok()?) as usize;
        if pointer == 0 {
            continue;
        }
        if names.len() != i {
            return None;
        }
        let bytes = data.get(pointer.checked_sub(data_va)?..)?;
        let name = &bytes[..bytes.iter().take(32).position(|&b| b == 0)?];
        let stem = name.strip_suffix(suffix)?;
        if stem.is_empty()
            || !stem
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return None;
        }
        let key = name.to_ascii_lowercase();
        archive.lookup(&key)?;
        names.push(key);
    }
    (!names.is_empty()).then_some(names)
}

impl Catalog {
    fn parse(data: &[u8], bmp: &Archive, music: &Archive, scripts: &Archive) -> Option<Self> {
        let tracks = table(data, DATA, MUSIC, TRACKS, b".ogg", music)?;
        let scenes = table(data, DATA, REPLAY, SCENES, b".s", scripts)?;
        if tracks.len() != TRACKS || scenes.len() != SCENES {
            return None;
        }
        let rows = (0..ROWS)
            .map(|row| table(data, DATA, CG + row * VARIANTS * 4, VARIANTS, b".bmp", bmp))
            .collect::<Option<_>>()?;
        // 440790 resolves the first matching body; 440CE0 reads four signed words.
        let mut actors = Vec::with_capacity(384);
        let mut icons = Vec::with_capacity(92);
        for i in 0..384 {
            let pointer = word(data, 0x4c5db8 - DATA + i * 4);
            let bytes = data.get(pointer.checked_sub(DATA)?..)?;
            let name = &bytes[..bytes.iter().take(32).position(|&b| b == 0)?];
            if !name.ends_with(b".bmp") {
                return None;
            }
            let base = 0x4c63b8 - DATA + i * 8;
            let grid = std::array::from_fn(|j| {
                let at = base + j * 2;
                i16::from_le_bytes([data[at], data[at + 1]])
            });
            if grid[2] <= 0 || grid[3] <= 0 {
                return None;
            }
            actors.push((name.to_vec(), grid));
            // Only the first 92 poses have icon anchors.
            if i >= 92 {
                continue;
            }
            let at = 0x4c6fb8 - DATA + i * 64;
            let anchors = std::array::from_fn(|j| {
                [
                    word(data, at + j * 8) as i32,
                    word(data, at + j * 8 + 4) as i32,
                ]
            });
            icons.push(anchors);
        }
        Some(Self {
            rows,
            tracks,
            scenes,
            actors,
            icons,
        })
    }

    fn pose(&self, name: &[u8]) -> Option<usize> {
        self.actors
            .iter()
            .position(|(key, _)| key.eq_ignore_ascii_case(name))
    }

    pub fn face_grid(&self, name: &[u8]) -> Option<[i16; 4]> {
        Some(self.actors[self.pose(name)?].1)
    }

    pub fn icon(&self, name: &[u8], cell: u8) -> Option<[i32; 2]> {
        let anchors = self.icons.get(self.pose(name)?)?;
        let at = *anchors.get(usize::from(cell))?;
        at.iter().all(|v| (-800..=800).contains(v)).then_some(at)
    }

    pub fn load(root: &Path) -> Result<Self, String> {
        Self::read(root).map_err(|e| format!("E2 extras catalog: {e}"))
    }

    fn read(root: &Path) -> io::Result<Self> {
        let bmp = Archive::open(root, "bmp.dat")?;
        let music = Archive::open(root, "bgm.dat")?;
        let scripts = Archive::open(root, "script.dat")?;
        let mut result = None;
        for item in fs::read_dir(root)? {
            let item = item?;
            let path = item.path();
            if !item.file_type()?.is_file()
                || !path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
            {
                continue;
            }
            let Some(bytes) = section(File::open(path)?, DATA, REPLAY + SCENES * 4 - DATA)? else {
                continue;
            };
            let Some(catalog) = Self::parse(&bytes, &bmp, &music, &scripts) else {
                continue;
            };
            if result.as_ref().is_some_and(|old| old != &catalog) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "conflicting E2 tables",
                ));
            }
            result = Some(catalog);
        }
        result.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "missing or inconsistent E2 tables",
            )
        })
    }

    /// 43f2db / 43ffda: stop at the first match, including duplicate names.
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

    pub fn row(&self, row: usize) -> &[Vec<u8>] {
        &self.rows[row]
    }
    pub fn track(&self, index: usize) -> &[u8] {
        let name = &self.tracks[index];
        &name[..name.len() - 4]
    }
    pub fn scene(&self, index: usize) -> &[u8] {
        &self.scenes[index]
    }
}
