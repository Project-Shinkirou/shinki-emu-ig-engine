//! E1 states 38 and 3A. Destination numbers are one-based, unlike the
//! persistent travel bits and visit counters.
use crate::{
    Revision,
    control::{State, Test},
    extras::{section, table},
};
use ig_resources::Archive;
use shinki_emu_sdk::resolve_game_file;
use std::{
    fs::{self, File},
    io,
    path::Path,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Travel {
        group: u8,
        alternate: bool,
        flags: u16,
    },
    Search {
        group: u8,
        zoom: bool,
        visit: usize,
    },
}

#[derive(Debug)]
pub struct Selection {
    pub target: Vec<u8>,
    pub change: Change,
}

// 49AEC0: destination x, y and the width of one of three label columns.
const LABELS: [(i32, i32, i32); 10] = [
    (182, 242, 104),
    (211, 284, 57),
    (237, 308, 81),
    (421, 244, 118),
    (563, 261, 69),
    (559, 308, 57),
    (529, 330, 105),
    (735, 306, 57),
    (691, 263, 93),
    (673, 283, 105),
];

// 4FD668, lengths at 4FD6FC. These are atlas IDs, not script numbers.
const DAYS: [&[u8]; 21] = [
    &[1, 2, 5],
    &[1, 2, 5],
    &[0, 1, 2, 4, 5],
    &[0, 1, 2, 4, 5, 8],
    &[0, 1, 2, 4, 5, 8],
    &[0, 1, 2, 4, 7],
    &[0, 1, 2, 4, 5, 8],
    &[0, 1, 2, 4, 8],
    &[0, 1, 2, 4, 5, 9],
    &[0, 1, 2, 4, 5, 9],
    &[0, 1, 2, 4, 6, 8],
    &[1, 2, 4, 5],
    &[0, 1, 2, 4, 5, 8],
    &[0, 1, 2, 3, 4, 5, 8],
    &[1, 3, 4, 5, 8],
    &[0, 1, 2, 3, 4],
    &[0, 1, 3, 4, 8],
    &[0, 2, 5, 9],
    &[0, 1, 2, 3, 4, 5],
    &[0, 1, 4, 5, 7],
    &[0, 1, 4, 5, 8],
];

const ROOMS: [(u8, usize); 10] = [
    (55, 7),
    (56, 2),
    (5, 8),
    (57, 6),
    (58, 8),
    (64, 10),
    (49, 5),
    (48, 6),
    (52, 8),
    (54, 7),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    None,
    ExitZoom,
    Zoom,
    Select(usize),
}

pub struct Map {
    pub index: usize,
    pub travel: bool,
    pub zoom: bool,
    alternate: bool,
    flags: u16,
    can_zoom: bool,
    targets: Vec<Vec<u8>>,
}

impl Map {
    pub fn new(root: &Path, state: &State, tag: u8, a: u8, b: u8) -> Result<Self, String> {
        let index = usize::from(a);
        if state.config().revision() != Revision::E1 {
            return Err("E1 map requires E1 state".into());
        }
        // The seventh travel and tenth search targets can occupy the next
        // row's slot zero (49CF40, 49FCFF). Do not truncate at the stride.
        let (address, count) = match tag {
            0x5a if index < DAYS.len() => (0x50c5fc + (index * 7 + 1) * 4, DAYS[index].len()),
            0x5c if index < ROOMS.len() => (0x50c848 + (index * 10 + 1) * 4, ROOMS[index].1),
            _ => return Err(format!("invalid E1 map {tag:02x}/{a}")),
        };
        let travel = tag == 0x5a;
        let can_zoom = match index {
            0 | 3 | 8 => !state.test(Test::Visit(0, 0)),
            4 => !state.test(Test::Visit(0, 0)) && !state.test(Test::Visit(0, 1)),
            _ => false,
        };
        let zoom = !travel && state.search_zoom();
        if zoom && !matches!(index, 0 | 3 | 4 | 8) {
            return Err(format!("E1 search {a} has no detail view"));
        }
        let targets =
            destinations(root, address, count).map_err(|e| format!("E1 map {tag:02x}/{a}: {e}"))?;
        Ok(Self {
            index,
            travel,
            zoom,
            can_zoom,
            targets,
            alternate: b != 0,
            flags: if b == 0 { 0 } else { state.map_flags() },
        })
    }

    pub fn room(&self) -> String {
        format!(
            "bg{:02}{}",
            ROOMS[self.index].0,
            if self.zoom { 'u' } else { 's' }
        )
    }

    pub fn labels(&self) -> impl Iterator<Item = (usize, i32, i32, i32, i32, bool)> + '_ {
        DAYS[self.index].iter().enumerate().map(|(i, &id)| {
            let (x, y, w) = LABELS[id as usize];
            (i, i32::from(id), x, y, w, self.flags & (1 << i) != 0)
        })
    }

    pub fn hit(&self, x: i32, y: i32, blue: u8) -> Hit {
        if self.travel {
            for (i, _, left, top, width, used) in self.labels() {
                if (left + 9..left + width - 9).contains(&x) && (top + 7..top + 21).contains(&y) {
                    return if used { Hit::None } else { Hit::Select(i) };
                }
            }
            return Hit::None;
        }
        if self.zoom {
            if !(81..720).contains(&x) || !(87..568).contains(&y) {
                return Hit::ExitZoom;
            }
        } else {
            if !(1..800).contains(&x) || !(61..600).contains(&y) {
                return Hit::None;
            }
            if blue == 1 && self.can_zoom {
                return Hit::Zoom;
            }
            if (self.index == 3 && blue > 3) || (self.index == 4 && blue > 2) {
                return Hit::None;
            }
        }
        match usize::from(blue) {
            n if n > 0 && n <= self.targets.len() => Hit::Select(n - 1),
            _ => Hit::None,
        }
    }

    pub fn selection(&mut self, index: usize) -> Option<Selection> {
        let target = self.targets.get_mut(index)?;
        if target.is_empty() {
            return None;
        }
        let change = if self.travel {
            let bit = 1 << index;
            if self.flags & bit != 0 {
                return None;
            }
            Change::Travel {
                group: self.index as u8,
                alternate: self.alternate,
                flags: self.flags | bit,
            }
        } else {
            Change::Search {
                group: self.index as u8,
                zoom: self.zoom,
                visit: index,
            }
        };
        Some(Selection {
            target: std::mem::take(target),
            change,
        })
    }
}

const DATA: usize = 0x507000;

/// Read the installed E1 data tables without loading the program.
fn visit_data(
    root: &Path,
    min_size: usize,
    mut visit: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !entry.file_type()?.is_file()
            || !Path::new(name)
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
        {
            continue;
        }
        let path = resolve_game_file(root, name).map_err(|_| io::ErrorKind::InvalidInput)?;
        let Some(data) = section(File::open(path)?, DATA, min_size)? else {
            continue;
        };
        visit(&data)?;
    }
    Ok(())
}

pub struct Speakers(Vec<Vec<Vec<u8>>>);
impl Speakers {
    pub fn load(root: &Path) -> io::Result<Self> {
        const TABLE: usize = 0x50b0f8 - DATA;
        let mut catalogs = Vec::new();
        visit_data(root, TABLE + 49 * 4, |data| {
            let keys = data[TABLE..TABLE + 49 * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&word| {
                    let address = u32::from_le_bytes(word) as usize;
                    let bytes = data.get(address.checked_sub(DATA)?..)?;
                    let end = bytes.iter().take(32).position(|&b| b == 0)?;
                    (end > 0).then(|| bytes[..end].to_vec())
                })
                .collect::<Option<Vec<_>>>();
            if let Some(keys) = keys
                && !catalogs.contains(&keys)
            {
                catalogs.push(keys);
            }
            Ok(())
        })?;
        if catalogs.is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self(catalogs))
    }
    pub fn key(&self, index: usize) -> Option<&[u8]> {
        self.0.first()?.get(index).map(Vec::as_slice)
    }
    pub fn atlas_index(&self, name: &[u8]) -> io::Result<Option<u8>> {
        let mut found = None;
        for table in &self.0 {
            if let Some(i) = table.iter().position(|key| key.eq_ignore_ascii_case(name)) {
                if found.is_some_and(|previous| previous != i) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                found = Some(i);
            }
        }
        Ok(found.map(|i| i as u8 + 1))
    }
    pub fn source(&self, name: &[u8]) -> io::Result<Option<(i32, i32)>> {
        Ok(self.atlas_index(name)?.map(|index| {
            let i = i32::from(index) - 1;
            ((i / 10) * 128, (i % 10) * 26)
        }))
    }
}

fn destinations(root: &Path, address: usize, count: usize) -> io::Result<Vec<Vec<u8>>> {
    let scripts = Archive::open(root, "script.dat")?;
    let mut found = None;
    visit_data(root, address + 4 * count - DATA, |data| {
        let Some(names) = table(data, DATA, address, count, b".s", &scripts) else {
            return Ok(());
        };
        if names.len() != count {
            return Ok(());
        }
        if found.as_ref().is_some_and(|old| old != &names) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "conflicting E1 map tables",
            ));
        }
        found = Some(names);
        Ok(())
    })?;
    found.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "missing or inconsistent E1 map table",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(travel: bool, index: usize) -> Map {
        Map {
            travel,
            index,
            alternate: true,
            flags: 0,
            zoom: false,
            can_zoom: true,
            targets: vec![
                b"next.s".to_vec();
                if travel {
                    DAYS[index].len()
                } else {
                    ROOMS[index].1
                }
            ],
        }
    }

    #[test]
    fn travel_uses_inset_and_position_not_label_id() {
        let mut m = map(true, 0);
        assert_eq!(m.hit(219, 291, 0), Hit::None);
        assert_eq!(m.hit(220, 291, 0), Hit::Select(0));
        assert_eq!(m.hit(259, 291, 0), Hit::None);
        m.flags = 1;
        assert_eq!(m.hit(220, 291, 0), Hit::None);
        assert_eq!(
            m.selection(2).unwrap().change,
            Change::Travel {
                group: 0,
                alternate: true,
                flags: 5
            }
        );
    }

    #[test]
    fn detail_mask_has_its_own_bounds_and_visits() {
        let mut m = map(false, 3);
        assert_eq!(m.hit(81, 87, 1), Hit::Zoom);
        assert_eq!(m.hit(81, 87, 6), Hit::None);
        m.zoom = true;
        assert_eq!(m.hit(80, 87, 6), Hit::ExitZoom);
        assert_eq!(m.hit(81, 87, 6), Hit::Select(5));
        assert_eq!(m.hit(81, 87, 255), Hit::None);
        assert_eq!(
            m.selection(5).unwrap().change,
            Change::Search {
                group: 3,
                zoom: true,
                visit: 5
            }
        );
    }
}
