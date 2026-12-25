//! State shared across script loads. Indices in the VM are zero-based; the
//! native choice pointer tables reserve entry zero for no selection.
use crate::{Revision, save::Config};
use std::{collections::BTreeSet, io};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Update {
    Section(i8),
    Subsection(u8),
    DisplayMode(u8),
    SetGlobal { bank: usize, index: usize },
    ClearVisits,
    Notebook { tag: u8, index: u8, value: u8 },
    Pair { index: usize, first: u8, second: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Test {
    Global(usize),
    MapAlternate,
    Visit(usize, i8),
    Investigation(usize, i8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Instruction {
    Update(Update),
    Branch(Test, usize),
    CommitInvestigation,
}

impl Instruction {
    pub fn decode(revision: Revision, record: &[u8]) -> Option<Self> {
        use Revision::*;
        let &[tag, width, a, b, ..] = record else {
            return None;
        };
        let target = || Some(u32::from_le_bytes(record.get(4..8)?.try_into().ok()?) as usize);
        let flags = match revision {
            E1 => 10,
            E2 => 8,
        };
        let update = match (revision, tag, width) {
            (_, 0x1e, 4) if a == 0 && b < 20 => Update::SetGlobal {
                bank: 0,
                index: b.into(),
            },
            (_, 0x21, 4) if a < flags && b == 0 => Update::SetGlobal {
                bank: 1,
                index: a.into(),
            },
            (E2, 0x2c, 4) | (E1, 0x33, 4) if a == 0 => Update::Section(b as i8),
            (E2, 0x2d, 4) if a == 0 => Update::Subsection(b),
            (E2, 0x38, 4) if a == 0 => Update::DisplayMode(b),
            (E1, 0x5d, 4) if a == 0 && b == 0 => Update::ClearVisits,
            (E1, 0x60 | 0x61 | 0x63..=0x65, 4) if a < 45 => Update::Notebook {
                tag,
                index: a,
                value: b,
            },
            (E1, 0x66, 4) if a < 9 => Update::Notebook {
                tag,
                index: a,
                value: b,
            },
            (E1, 0x70, 4) if a <= 1 && b == 0 => Update::DisplayMode(a),
            (E1, 0x6d, 4) if a < 45 && b == 0 => Update::Notebook {
                tag,
                index: a,
                value: 1,
            },
            (E1, 0x7a, 4) if a < 45 => Update::Notebook {
                tag,
                index: a,
                value: b,
            },
            (E1, 0x73, 4) if a < 50 && b == 0 => Update::Notebook {
                tag,
                index: a,
                value: 1,
            },
            (E1, 0x75, 4) if a < 50 => Update::Notebook {
                tag,
                index: a,
                value: b,
            },
            (E1, 0x68 | 0x76..=0x79, 4) => Update::Notebook {
                tag,
                index: a,
                value: b,
            },
            (E1, 0x74, 8) if a < 50 => Update::Pair {
                index: a.into(),
                first: b,
                second: *record.get(4)?,
            },
            (E2, 0x34, 8) | (E1, 0x3b, 8) if a < flags && b == 0 => {
                return Some(Self::Branch(Test::Global(a.into()), target()?));
            }
            (E1, 0x5b, 8) if a == 0 && b == 0 => {
                return Some(Self::Branch(Test::MapAlternate, target()?));
            }
            (E1, 0x5e, 8) if a < 20 => {
                return Some(Self::Branch(Test::Visit(a.into(), b as i8), target()?));
            }
            (E1, 0x67, 4) if a == 0 && b == 0 => return Some(Self::CommitInvestigation),
            (E1, 0x69, 8) if a < 4 => {
                return Some(Self::Branch(
                    Test::Investigation(a.into(), b as i8),
                    target()?,
                ));
            }
            _ => return None,
        };
        Some(Self::Update(update))
    }
}

#[derive(Clone, Debug)]
pub struct State {
    revision: Revision,
    section: u8,
    subsection: u8,
    display_mode: u8,
    extended_read: BTreeSet<u32>,
    alternate: bool,
    travel_group: u8,
    search_group: u8,
    map_flags: u16,
    search_zoom: bool,
    visits: [u8; 20],
    investigation: [u8; 4],
    pairs: [[u8; 2]; 50],
    notebook: Option<Box<Notebook>>,
    config: Config,
}

impl State {
    pub fn new(revision: Revision) -> Self {
        Self::with_config(Config::initial(revision))
    }

    pub fn with_config(config: Config) -> Self {
        Self {
            revision: config.revision(),
            section: 0,
            subsection: 0,
            display_mode: u8::from(config.revision() == Revision::E1),
            extended_read: BTreeSet::new(),
            alternate: false,
            travel_group: 0,
            search_group: 0,
            map_flags: 0,
            search_zoom: false,
            visits: [0; 20],
            investigation: [0; 4],
            pairs: [[0; 2]; 50],
            notebook: (config.revision() == Revision::E1).then(|| Box::new(Notebook::default())),
            config,
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }
    pub fn finish_prologue(&mut self) {
        if self.config.revision() == Revision::E2 {
            let progress = &mut self.config.raw_mut()[0x1a];
            *progress = (*progress).max(1);
        }
    }
    pub fn settings_and_notebook(&mut self) -> (&mut Config, Option<&Notebook>) {
        (&mut self.config, self.notebook.as_deref())
    }
    pub fn config_mut(&mut self) -> &mut Config {
        &mut self.config
    }
    pub fn section(&self) -> u8 {
        self.section
    }
    pub fn subsection(&self) -> u8 {
        self.subsection
    }
    pub fn display_mode(&self) -> u8 {
        self.display_mode
    }
    pub fn map_flags(&self) -> u16 {
        self.map_flags
    }
    pub fn search_zoom(&self) -> bool {
        self.search_zoom
    }
    pub fn apply_map(&mut self, change: crate::map::Change) {
        match change {
            crate::map::Change::Travel {
                group,
                alternate,
                flags,
            } => {
                self.travel_group = group;
                self.alternate = alternate;
                self.map_flags = flags;
            }
            crate::map::Change::Search { group, zoom, visit } => {
                self.search_group = group;
                self.search_zoom = zoom;
                self.visits[visit] = self.visits[visit].wrapping_add(1);
            }
        }
    }
    pub fn set_investigation(&mut self, selected: [u8; 4]) {
        self.investigation = selected;
    }
    pub fn notebook_mut(&mut self) -> Option<&mut Notebook> {
        self.notebook.as_deref_mut()
    }
    pub fn notebook(&self) -> Option<&Notebook> {
        self.notebook.as_deref()
    }
    pub fn pair(&self, index: usize) -> Option<[u8; 2]> {
        self.pairs.get(index).copied()
    }
    pub fn global(&self, bank: usize, index: usize) -> bool {
        matches!(self.config.global(bank, index), Ok(true))
    }
    pub fn seen(&self, group: usize, index: usize) -> bool {
        matches!(self.config.choice(group, index), Ok(true))
    }
    pub fn is_read(&self, id: u32) -> bool {
        self.extended_read.contains(&id) || matches!(self.config.read(id as usize), Ok(true))
    }
    pub fn mark_read(&mut self, id: u32) -> io::Result<()> {
        // E2 contains an ID beyond the native table. Keep it in memory only.
        if id < 60_000 {
            return self.config.set_read(id as usize, true);
        }
        self.extended_read.insert(id);
        Ok(())
    }
    pub fn select(&mut self, group: usize, index: usize) -> io::Result<()> {
        self.config.set_choice(group, index, true)
    }
    pub fn update(&mut self, update: Update) -> io::Result<()> {
        match update {
            Update::Section(value) => {
                if let Ok(value) = u8::try_from(value) {
                    self.section = value;
                }
            }
            Update::Subsection(value) => self.subsection = value,
            Update::DisplayMode(value) => self.display_mode = value,
            Update::SetGlobal { bank, index } => {
                self.config.set_global(bank, index, true)?;
            }
            Update::ClearVisits => {
                self.visits.fill(0);
                self.search_group = 0;
                self.search_zoom = false;
            }
            Update::Notebook { tag, index, value } => self
                .notebook
                .as_mut()
                .ok_or(io::ErrorKind::InvalidInput)?
                .write(tag, index, value)?,
            Update::Pair {
                index,
                first,
                second,
            } => {
                *self
                    .pairs
                    .get_mut(index)
                    .ok_or(io::ErrorKind::InvalidInput)? = [first, second];
            }
        }
        Ok(())
    }
    pub(crate) fn store_e1(&self, bytes: &mut [u8]) {
        let book = self.notebook.as_ref().unwrap();
        bytes[0x903e] = self.subsection;
        bytes[0x903f] = self.section;
        bytes[0x9041] = self.display_mode;
        bytes[0x905d] = book.tab;
        bytes[0x905f] = self.travel_group;
        bytes[0x906b] = self.search_group;
        bytes[0x9060] = self.alternate.into();
        for (i, value) in bytes[0x9061..0x906b].iter_mut().enumerate() {
            *value = ((self.map_flags >> i) & 1) as u8;
        }
        bytes[0x906c] = self.search_zoom.into();
        bytes[0x906d..0x9081].copy_from_slice(&self.visits);
        bytes[0x9081..0x9a77].copy_from_slice(&book.data);
        for (i, [a, b]) in self.pairs.iter().copied().enumerate() {
            bytes[0x9982 + i] = a;
            bytes[0x99b4 + i] = b;
        }
    }

    /// Apply only validated control fields; scene and PC restoration are separate.
    pub fn restore(&mut self, slot: &crate::save::Slot) -> io::Result<()> {
        if slot.revision() != self.revision {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let bytes = slot.as_bytes();
        match self.revision {
            Revision::E2 => {
                self.section = bytes[0x1d5747];
                self.subsection = bytes[0x1d5746];
                self.display_mode = bytes[0x1d5752];
            }
            Revision::E1 => {
                self.section = bytes[0x903f];
                self.subsection = bytes[0x903e];
                self.travel_group = bytes[0x905f];
                self.search_group = bytes[0x906b];
                self.alternate = bytes[0x9060] != 0;
                self.map_flags = bytes[0x9061..0x906b]
                    .iter()
                    .enumerate()
                    .fold(0, |mask, (i, b)| mask | (u16::from(*b != 0) << i));
                self.search_zoom = bytes[0x906c] != 0;
                self.display_mode = bytes[0x9041];
                self.notebook.as_mut().unwrap().restore(bytes)?;
                self.visits.copy_from_slice(&bytes[0x906d..0x9081]);
                for (i, pair) in self.pairs.iter_mut().enumerate() {
                    *pair = [bytes[0x9982 + i], bytes[0x99b4 + i]];
                }
            }
        }
        Ok(())
    }

    pub fn commit_investigation(&self, registers: &mut [i32]) -> io::Result<()> {
        // 473150 visits three of the four slots used by 69. Each hit sets
        // one dword relative to 2F80, leaving earlier discoveries intact.
        const IDS: [u8; 13] = [2, 5, 6, 7, 8, 9, 10, 11, 12, 18, 26, 27, 29];
        const START: usize = (0x2f80 - 0x2dac) / 4;
        if self.revision != Revision::E1 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let flags = registers
            .get_mut(START..START + IDS.len())
            .ok_or(io::ErrorKind::InvalidInput)?;
        for (flag, id) in flags.iter_mut().zip(IDS) {
            if self.investigation[..3].contains(&id) {
                *flag = 1;
            }
        }
        Ok(())
    }

    pub fn test(&self, condition: Test) -> bool {
        match condition {
            Test::Global(i) => self.global(1, i),
            Test::MapAlternate => self.alternate,
            Test::Visit(i, value) => self
                .visits
                .get(i)
                .is_some_and(|&count| i16::from(count) == i16::from(value)),
            Test::Investigation(i, value) => self
                .investigation
                .get(i)
                .is_some_and(|&id| i16::from(id) == i16::from(value)),
        }
    }
}

// E1 stores the notebook as parallel byte arrays, not a list of structs.
// Keep native offsets so the order and unread marks survive a slot restore.
#[derive(Clone, Debug)]
pub struct Notebook {
    data: [u8; 0x9a77 - 0x9081],
    marked: [bool; 45],
    tab: u8,
}

impl Default for Notebook {
    fn default() -> Self {
        Self {
            data: [0; 0x9a77 - 0x9081],
            marked: [false; 45],
            tab: 0,
        }
    }
}

impl Notebook {
    const BASE: usize = 0x9081;
    const ORDER: usize = 0x92ea - Self::BASE;
    const COUNT: usize = 0x93ea - Self::BASE;

    fn restore(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes[0x91bc] > 45 || bytes[0x97eb] > 100 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.data.copy_from_slice(&bytes[Self::BASE..0x9a77]);
        self.marked.fill(false);
        self.tab = bytes[0x905d];
        Ok(())
    }
    pub fn people(&self) -> &[u8] {
        let at = 0x918f - Self::BASE;
        &self.data[at..at + usize::from(self.data[0x91bc - Self::BASE])]
    }
    pub fn records(&self) -> impl Iterator<Item = [u8; 2]> + '_ {
        (0..usize::from(self.data[0x97eb - Self::BASE])).map(|i| {
            [
                self.data[0x97ec - Self::BASE + i],
                self.data[0x9850 - Self::BASE + i],
            ]
        })
    }
    pub fn order(&self) -> &[u8] {
        &self.data[Self::ORDER..Self::ORDER + usize::from(self.data[Self::COUNT])]
    }
    fn offset(tag: u8, index: u8) -> Option<usize> {
        let base = match tag {
            0x7a if index < 45 => 0x9a4a,
            0x60 | 0x61 if index < 45 => 0x9081 + 45 * usize::from(tag - 0x60),
            0x73 if index < 50 => 0x9950,
            0x75 if index < 50 => 0x9a18,
            0x63..=0x65 if index < 45 => 0x9108 + 45 * usize::from(tag - 0x63),
            0x66 if index < 9 => 0x98b4,
            0x68 => 0x91ea,
            0x76..=0x78 => 0x93eb + 256 * usize::from(tag - 0x76),
            _ => return None,
        };
        Some(base - Self::BASE + usize::from(index))
    }
    pub fn value(&self, tag: u8, index: u8) -> Option<u8> {
        if tag == 0x6d {
            return self
                .people()
                .iter()
                .position(|&id| id == index)
                .map(|i| u8::from(self.marked[i]));
        }
        Some(self.data[Self::offset(tag, index)?])
    }
    pub fn node_visible(&self, index: u8) -> bool {
        self.value(0x73, index).is_some_and(|v| v != 0)
    }
    pub fn edge(&self, index: u8) -> [u8; 2] {
        [
            u8::from(self.unread(0x75, index).unwrap_or(false)),
            self.value(0x75, index).unwrap_or(0),
        ]
    }
    pub fn map_place(&self, index: u8) -> u8 {
        if index >= 19 {
            return 0;
        }
        self.data[0x98bd - Self::BASE + usize::from(index)]
    }
    pub fn tab(&self) -> u8 {
        self.tab
    }
    pub fn set_tab(&mut self, tab: u8) {
        self.tab = tab;
    }
    pub fn mark_read(&mut self, tag: u8, index: u8) {
        let start = match tag {
            0x60 if index < 45 => 0x91bd,
            0x68 => 0x96eb,
            _ => return,
        };
        self.data[start - Self::BASE + usize::from(index)] = 0;
    }
    pub fn unread(&self, tag: u8, index: u8) -> Option<bool> {
        let start = match tag {
            0x60 | 0x61 | 0x63..=0x65 if index < 45 => 0x91bd,
            0x75 if index < 50 => 0x99e6,
            0x68 => 0x96eb,
            _ => return None,
        };
        Some(self.data[start - Self::BASE + usize::from(index)] != 0)
    }
    fn write(&mut self, tag: u8, index: u8, value: u8) -> io::Result<()> {
        if tag == 0x6d {
            // 4730C0 scans discovery positions, deliberately excluding row zero.
            if let Some((i, _)) = self
                .people()
                .iter()
                .enumerate()
                .skip(1)
                .find(|&(_, id)| *id == index)
            {
                self.marked[i] = true;
            }
            return Ok(());
        }
        if tag == 0x79 {
            let count = usize::from(self.data[0x97eb - Self::BASE]);
            if count >= 100 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.data[0x97ec - Self::BASE + count] = index;
            self.data[0x9850 - Self::BASE + count] = value;
            self.data[0x97eb - Self::BASE] += 1;
            return Ok(());
        }
        let at = Self::offset(tag, index).ok_or(io::ErrorKind::InvalidInput)?;
        match tag {
            0x61 | 0x63..=0x65 => self.data[0x91bd - Self::BASE + usize::from(index)] = 1,
            0x75 => self.data[0x99e6 - Self::BASE + usize::from(index)] = 1,
            0x60 | 0x68 => {
                let (order, count_at, limit, flag) = if tag == 0x60 {
                    (0x918f - Self::BASE, 0x91bc - Self::BASE, 45, 0x91bd)
                } else {
                    (Self::ORDER, Self::COUNT, 255, 0x96eb)
                };
                // 472677 and 472DA7 include the next slot in their search.
                let count = self.data[count_at];
                let next = order + usize::from(count);
                if count == 0 || !self.data[order..=next].contains(&index) {
                    if count >= limit {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    self.data[count_at] += 1;
                    self.data[next] = index;
                }
                self.data[flag - Self::BASE + usize::from(index)] = 1;
            }
            _ => {}
        }
        self.data[at] = value;
        Ok(())
    }
}

#[test]
fn investigation_only_sets_matching_flags_from_the_first_three_slots() {
    let mut state = State::new(Revision::E1);
    state.investigation = [29, 2, 18, 5];
    let mut registers = [0; 256];
    registers[120] = 7;
    state.commit_investigation(&mut registers).unwrap();
    assert_eq!(
        &registers[117..130],
        &[1, 0, 0, 7, 0, 0, 0, 0, 0, 1, 0, 0, 1]
    );
    assert!(state.test(Test::Investigation(3, 5)));
}
