//! Himorogi 10006120 writes a 32-bit BMP followed by Script.dll state.
use crate::REGISTER_COUNT;
use ig_resources::{Archive, Layout, SlotCheckpoint, read_checkpoint};
use shinki_emu_sdk::resolve_game_file;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

const RECORD_SIZE: u64 = 0x32930;

/// `dir` is the caller-selected save directory, not an inferred language path.
pub fn slot_checkpoint<'a>(
    dir: &Path,
    id: u32,
    scripts: &'a Archive,
) -> io::Result<SlotCheckpoint<'a>> {
    if !matches!(scripts.layout(), Layout::IgaV2 { .. }) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let (mut file, base, _, _) = open_record(dir, id)?;
    read_checkpoint(
        &mut file,
        scripts,
        base,
        base + 0xc05,
        base + 0xe08,
        REGISTER_COUNT,
        128,
    )
}

fn open_record(dir: &Path, id: u32) -> io::Result<(File, u64, u32, u32)> {
    if id >= 100 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let path = resolve_game_file(dir, &format!("savedata{id:02}.dat"))
        .map_err(|_| io::ErrorKind::InvalidData)?;
    let mut file = File::open(path)?;
    let mut prefix = [0; 54];
    file.read_exact(&mut prefix)?;
    let dword = |at: usize| u32::from_le_bytes(prefix[at..at + 4].try_into().unwrap());
    let base = u64::from(dword(2));
    let (w, h) = (dword(18), dword(22));
    if &prefix[..2] != b"BM"
        || dword(10) != 54
        || dword(14) != 40
        || dword(26) != 0x200001
        || dword(30) != 0
        || !(1..=1280).contains(&w)
        || !(1..=720).contains(&h)
        || base != 54 + 4 * u64::from(w) * u64::from(h)
        || base + RECORD_SIZE > file.metadata()?.len()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((file, base, w, h))
}

/// 100176E0 serializes the state after the image stream; opaque bytes are
/// retained, including unused history rows and the exact original timestamp.
pub struct Record {
    bytes: Box<[u8]>,
}

pub(crate) const MAX_ROWS: usize = 100;
const ROW_LEFT: usize = 0x325e6;
const ROW_RIGHT: usize = ROW_LEFT + MAX_ROWS;
const ROW_COUNT: usize = ROW_RIGHT + MAX_ROWS;
const ANSWERS: usize = 0x326d7;

pub type ChoiceSnapshot<'a> = (u8, &'a [(usize, &'a [u8])]);

pub struct Snapshot<'a> {
    pub script: &'a [u8],
    pub pc: u32,
    pub registers: &'a [i32],
    pub stage: &'a crate::scene::Stage,
    pub section: [u8; 2],
    pub display: crate::control::Display,
    pub chapter: u8,
    pub rows: &'a [[u8; 2]],
    pub answers: &'a [u8; 20],
    pub answer_context: &'a [u8; 18],
    pub input: [u8; 5],
    pub lists: &'a crate::control::SlotLists,
    pub speaker: &'a [u8],
    pub line: &'a [u8],
    pub bgm: &'a [u8],
    pub effects: &'a [Vec<u8>; 2],
    pub choice: Option<ChoiceSnapshot<'a>>,
    pub timestamp: [u16; 6],
}

fn write_field(dst: &mut [u8], src: &[u8]) -> io::Result<()> {
    if src.len() >= dst.len() || src.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    dst[..src.len()].copy_from_slice(src);
    Ok(())
}

impl Record {
    pub fn capture<'a>(
        snapshot: Snapshot<'_>,
        history: impl ExactSizeIterator<Item = [&'a [u8]; 3]>,
    ) -> io::Result<Self> {
        let s = snapshot;
        if history.len() > 250
            || s.rows.len() > MAX_ROWS
            || s.registers.len() != REGISTER_COUNT
            || s.script.is_empty()
            || s.script.iter().any(|b| matches!(b, b'/' | b'\\' | b':'))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut bytes = vec![0; RECORD_SIZE as usize].into_boxed_slice();
        bytes[..4].copy_from_slice(&s.pc.to_le_bytes());
        bytes[4] = if s.choice.is_some() { 7 } else { 3 };
        write_field(&mut bytes[5..0x105], &s.stage.background)?;
        write_field(&mut bytes[0xb05..0xc05], &s.stage.portrait)?;
        write_field(&mut bytes[0xc05..0xc85], s.script)?;
        write_field(&mut bytes[0xc85..0xd85], s.line)?;
        write_field(&mut bytes[0xd85..0xe05], s.speaker)?;
        write_field(&mut bytes[0x314e1..0x315e1], s.bgm)?;
        write_field(&mut bytes[0x315e1..0x316e1], &s.effects[0])?;
        write_field(&mut bytes[0x316e1..0x317e1], &s.effects[1])?;
        for (word, value) in bytes[0xe08..0x1208]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(s.registers)
        {
            *word = value.to_le_bytes();
        }
        bytes[0x1208] = u8::from(s.stage.vertical);
        bytes[0x32704..0x32708].copy_from_slice(&s.stage.page_rows.to_le_bytes());
        for (i, icon) in s.stage.icons.iter().enumerate() {
            bytes[0x13a4 + i] = icon.kind;
            bytes[0x14c8 + i] = u8::from(icon.active);
            for (plane, value) in icon.destination.iter().chain(&icon.source).enumerate() {
                let at = 0x13ae + plane * 20 + i * 2;
                bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
            }
            for (plane, value) in [icon.interval, icon.alpha, icon.cycles]
                .into_iter()
                .enumerate()
            {
                let at = 0x1450 + plane * 40 + i * 4;
                bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
        }
        for (i, actor) in s.stage.actors.iter().enumerate() {
            let offset = 0x105 + 256 * i;
            write_field(&mut bytes[offset..offset + 256], &actor.name)?;
            bytes[0x120a + i * 2..0x120c + i * 2].copy_from_slice(&actor.center_x.to_le_bytes());
            bytes[0x121e + i * 2..0x1220 + i * 2].copy_from_slice(&actor.top.to_le_bytes());
            bytes[0x1232 + i] = actor.scale;
        }
        bytes[0x14d4..0x14d8].copy_from_slice(&(history.len() as u32).to_le_bytes());
        for (i, row) in history.enumerate() {
            for (plane, field) in row.into_iter().enumerate() {
                let start = 0x14d8 + plane * 65536 + i * 256;
                write_field(&mut bytes[start..start + 256], field)?;
            }
        }
        if let Some((group, options)) = s.choice {
            if !(1..=4).contains(&options.len()) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            // 10029A70 restores the active choice UI at phase 2, visible.
            bytes[0x32708..0x3270a].copy_from_slice(&[2, 1]);
            bytes[0x3291c] = group;
            bytes[0x3291d] = options.len() as u8;
            for (i, &(target, label)) in options.iter().enumerate() {
                let at = 0x3270a + i * 128;
                write_field(&mut bytes[at..at + 128], label)?;
                let target = u32::try_from(target).map_err(|_| io::ErrorKind::InvalidInput)?;
                bytes[0x3290c + 4 * i..0x32910 + 4 * i].copy_from_slice(&target.to_le_bytes());
            }
        }
        bytes[0x314da..0x314dc].copy_from_slice(&s.display.section);
        bytes[0x314dc..0x314de].copy_from_slice(&s.section);
        bytes[0x314de] = u8::from(s.stage.fill.is_some());
        bytes[0x314df] = s.chapter;
        // 10017CCF stores the two columns separately, then the active count.
        for (i, &[left, right]) in s.rows.iter().enumerate() {
            bytes[ROW_LEFT + i] = left;
            bytes[ROW_RIGHT + i] = right;
        }
        bytes[ROW_COUNT] = s.rows.len() as u8;
        bytes[0x326c5..ANSWERS].copy_from_slice(s.answer_context);
        bytes[ANSWERS..ANSWERS + 20].copy_from_slice(s.answers);
        bytes[0x326f7..0x326fc].copy_from_slice(&s.input);
        crate::control::SlotLists::copy_fields(&mut bytes[0x317e4..ROW_LEFT], &s.lists.0);
        bytes[0x32922] = s.lists.1.mode;
        bytes[0x317e1] = s.lists.1.flags[0];
        bytes[0x317e2..0x317e4].copy_from_slice(&s.stage.script_flags);
        bytes[0x326af..0x326c3].copy_from_slice(&s.lists.1.flags[1..]);
        bytes[0x326c3..0x326c5].copy_from_slice(&s.lists.1.pages);
        bytes[0x3291e..0x32921].copy_from_slice(&[
            s.display.current,
            s.display.background,
            s.display.pending,
        ]);
        bytes[0x32921] = s.stage.mode;
        for (word, value) in bytes[0x32924..]
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(s.timestamp)
        {
            *word = value.to_le_bytes();
        }
        Ok(Self { bytes })
    }
    pub fn load(dir: &Path, id: u32) -> io::Result<Self> {
        let (mut file, base, _, _) = open_record(dir, id)?;
        file.seek(SeekFrom::Start(base))?;
        let mut bytes = vec![0; RECORD_SIZE as usize].into_boxed_slice();
        file.read_exact(&mut bytes)?;
        Self::parse(bytes)
    }
    pub fn load_card(dir: &Path, id: u32) -> io::Result<(Self, u32, u32, Vec<u8>)> {
        let (mut file, base, w, h) = open_record(dir, id)?;
        let mut pixels = vec![0; base as usize - 54];
        for row in pixels.rchunks_exact_mut(w as usize * 4) {
            file.read_exact(row)?;
            for pixel in row.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        let mut bytes = vec![0; RECORD_SIZE as usize].into_boxed_slice();
        file.read_exact(&mut bytes)?;
        Ok((Self::parse(bytes)?, w, h, pixels))
    }
    /// Retain the exact 14+40 byte native header and bottom-up BGRA layout.
    pub fn encode_with_preview(&self, width: u32, height: u32, rgba: &[u8]) -> io::Result<Vec<u8>> {
        if !(1..=1280).contains(&width)
            || !(1..=720).contains(&height)
            || rgba.len() != width as usize * height as usize * 4
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let base = 54 + rgba.len();
        let mut file = Vec::with_capacity(base + self.bytes.len());
        file.resize(54, 0);
        file[..2].copy_from_slice(b"BM");
        for (at, value) in [
            (2, base as u32),
            (10, 54),
            (14, 40),
            (18, width),
            (22, height),
            (26, 0x200001),
        ] {
            file[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        for row in rgba.rchunks_exact(width as usize * 4) {
            for pixel in row.as_chunks::<4>().0 {
                file.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
            }
        }
        file.extend_from_slice(&self.bytes);
        Ok(file)
    }
    pub fn parse(bytes: Box<[u8]>) -> io::Result<Self> {
        if bytes.len() != RECORD_SIZE as usize {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let record = Self { bytes };
        if record.history_len() > 250
            || record.bytes[0x1208] > 1
            || record.word(0x32704) as usize > record.history_len()
            || record.bytes[0x3291d] > 4
            || usize::from(record.bytes[ROW_COUNT]) > MAX_ROWS
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for i in 0..12 {
            record.field(5 + 256 * i, 256)?;
        }
        record.field(0xc05, 128)?;
        record.field(0xd85, 128)?;
        record.field(0xc85, 256)?;
        record.field(0x314e1, 256)?;
        record.field(0x315e1, 256)?;
        record.field(0x316e1, 256)?;
        for i in 0..record.history_len() {
            record.history(i)?;
        }
        for i in 0..record.choice_count() {
            record.choice(i)?;
        }
        Ok(record)
    }
    fn field(&self, at: usize, len: usize) -> io::Result<&[u8]> {
        let data = &self.bytes[at..at + len];
        let end = data
            .iter()
            .position(|&b| b == 0)
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(&data[..end])
    }
    fn word(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.bytes[at..at + 4].try_into().unwrap())
    }
    pub fn checkpoint<'a>(&self, scripts: &'a Archive) -> io::Result<SlotCheckpoint<'a>> {
        if !matches!(scripts.layout(), Layout::IgaV2 { .. }) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        read_checkpoint(
            &mut io::Cursor::new(&self.bytes[..]),
            scripts,
            0,
            0xc05,
            0xe08,
            REGISTER_COUNT,
            128,
        )
    }
    pub fn pc(&self) -> u32 {
        self.word(0)
    }
    pub fn script(&self) -> &[u8] {
        self.field(0xc05, 128).unwrap()
    }
    pub fn line(&self) -> &[u8] {
        self.field(0xc85, 256).unwrap()
    }
    pub fn speaker(&self) -> &[u8] {
        self.field(0xd85, 128).unwrap()
    }
    pub fn effects(&self) -> [&[u8]; 2] {
        [
            self.field(0x315e1, 256).unwrap(),
            self.field(0x316e1, 256).unwrap(),
        ]
    }
    pub fn bgm(&self) -> &[u8] {
        self.field(0x314e1, 256).unwrap()
    }
    pub fn registers(&self) -> impl Iterator<Item = i32> + '_ {
        self.bytes[0xe08..0x1208]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&b| i32::from_le_bytes(b))
    }
    pub fn stage(&self) -> crate::scene::Stage {
        let mut stage = crate::scene::Stage::default();
        stage
            .background
            .extend_from_slice(self.field(5, 256).unwrap());
        // Both load paths reset +452 before restoring +449. No RGB word
        // is serialized; 100291D3 adds FF000000 to the cleared color.
        if self.bytes[0x314de] != 0 {
            stage.fill = Some(0xff000000);
        }
        stage
            .portrait
            .extend_from_slice(self.field(0xb05, 256).unwrap());
        stage.mode = self.bytes[0x32921];
        stage
            .script_flags
            .copy_from_slice(&self.bytes[0x317e2..0x317e4]);
        stage.vertical = self.bytes[0x1208] != 0;
        stage.page_rows = self.word(0x32704);
        for i in 0..stage.icons.len() {
            let mut icon = crate::scene::Icon {
                kind: self.bytes[0x13a4 + i],
                active: self.bytes[0x14c8 + i] != 0,
                interval: self.word(0x1450 + i * 4),
                alpha: self.word(0x1478 + i * 4),
                cycles: self.word(0x14a0 + i * 4),
                ..Default::default()
            };
            for (plane, value) in icon
                .destination
                .iter_mut()
                .chain(&mut icon.source)
                .enumerate()
            {
                let at = 0x13ae + plane * 20 + i * 2;
                *value = i16::from_le_bytes(self.bytes[at..at + 2].try_into().unwrap());
            }
            stage.set_icon(i, icon);
        }
        for (index, actor) in stage.actors.iter_mut().enumerate() {
            let (name, x, y, scale) = self.actor(index).unwrap();
            actor.name.extend_from_slice(name);
            actor.center_x = x;
            actor.top = y;
            actor.scale = scale;
        }
        stage
    }
    pub(crate) fn display(&self) -> crate::control::Display {
        crate::control::Display {
            section: self.bytes[0x314da..0x314dc].try_into().unwrap(),
            current: self.bytes[0x3291e],
            background: self.bytes[0x3291f],
            pending: self.bytes[0x32920],
        }
    }
    pub fn section(&self) -> [u8; 2] {
        [self.bytes[0x314dc], self.bytes[0x314dd]]
    }
    pub fn chapter(&self) -> u8 {
        self.bytes[0x314df]
    }

    pub(crate) fn rows(&self) -> impl ExactSizeIterator<Item = [u8; 2]> + '_ {
        (0..usize::from(self.bytes[ROW_COUNT]))
            .map(|i| [self.bytes[ROW_LEFT + i], self.bytes[ROW_RIGHT + i]])
    }
    pub(crate) fn list_header(&self) -> crate::control::ListHeader {
        let mut flags = [0; 21];
        flags[0] = self.bytes[0x317e1];
        flags[1..].copy_from_slice(&self.bytes[0x326af..0x326c3]);
        crate::control::ListHeader {
            flags,
            mode: self.bytes[0x32922],
            pages: self.bytes[0x326c3..0x326c5].try_into().unwrap(),
        }
    }
    pub(crate) fn lists(&self) -> &[u8] {
        &self.bytes[0x317e4..ROW_LEFT]
    }
    pub(crate) fn branch_fields(&self) -> [u8; 5] {
        self.bytes[0x326f7..0x326fc].try_into().unwrap()
    }
    pub(crate) fn answer_context(&self) -> [u8; 18] {
        self.bytes[0x326c5..ANSWERS].try_into().unwrap()
    }
    pub(crate) fn answers(&self) -> [u8; 20] {
        self.bytes[ANSWERS..ANSWERS + 20].try_into().unwrap()
    }

    pub fn state(&self) -> u8 {
        self.bytes[4]
    }
    pub fn timestamp(&self) -> [u16; 6] {
        std::array::from_fn(|i| {
            let at = 0x32924 + 2 * i;
            u16::from_le_bytes([self.bytes[at], self.bytes[at + 1]])
        })
    }
    pub fn history_len(&self) -> usize {
        self.word(0x14d4) as usize
    }
    pub fn history(&self, index: usize) -> io::Result<[&[u8]; 3]> {
        if index >= self.history_len() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let start = 0x14d8 + index * 256;
        Ok([
            self.field(start, 256)?,
            self.field(start + 0x10000, 256)?,
            self.field(start + 0x20000, 256)?,
        ])
    }
    pub fn choice_count(&self) -> usize {
        usize::from(self.bytes[0x3291d])
    }
    pub fn choice_group(&self) -> u8 {
        self.bytes[0x3291c]
    }
    pub fn choice(&self, index: usize) -> io::Result<(u32, &[u8])> {
        if index >= self.choice_count() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok((
            self.word(0x3290c + index * 4),
            self.field(0x3270a + index * 128, 128)?,
        ))
    }
    pub fn actor(&self, index: usize) -> io::Result<(&[u8], i16, i16, u8)> {
        if index >= 10 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let pos = |base: usize| {
            let at = base + 2 * index;
            i16::from_le_bytes([self.bytes[at], self.bytes[at + 1]])
        };
        Ok((
            self.field(0x105 + index * 256, 256)?,
            pos(0x120a),
            pos(0x121e),
            self.bytes[0x1232 + index],
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn nonzero_record_offset_and_truncated_or_mismatched_slots() {
        let dir = std::env::temp_dir().join(format!("ig-omega-slot-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mut iga = vec![0; 16];
        iga[..4].copy_from_slice(b"IGA0");
        iga[8] = 2;
        iga[12] = 2;
        iga.extend([7, 1, 1, 3, 15]);
        iga.extend(b"start.s".iter().map(|b| b * 2 + 1));
        iga.push(0);
        fs::write(dir.join("script.iga"), iga).unwrap();
        let scripts = Archive::open(&dir, "script.iga").unwrap();
        let path = dir.join("savedata03.dat");
        let base = 54 + 8;
        let empty = Record::parse(vec![0; RECORD_SIZE as usize].into_boxed_slice()).unwrap();
        let mut bytes = empty
            .encode_with_preview(1, 2, &[1, 2, 3, 4, 5, 6, 7, 8])
            .unwrap();
        assert_eq!(&bytes[54..base], &[7, 6, 5, 8, 3, 2, 1, 4]);
        assert_eq!(&bytes[2..6], &62u32.to_le_bytes());
        assert!(empty.encode_with_preview(142, 80, &[]).is_err());
        bytes[base..base + 4].copy_from_slice(&1234u32.to_le_bytes());
        bytes[base + 0xc05..base + 0xc0c].copy_from_slice(b"START.S");
        bytes[base + 0x1204..base + 0x1208].copy_from_slice(&(-9i32).to_le_bytes());
        fs::write(&path, &bytes).unwrap();
        let slot = slot_checkpoint(&dir, 3, &scripts).unwrap();
        assert_eq!(slot.pc, 1234);
        assert_eq!(slot.script, b"start.s");
        assert_eq!(slot.registers[255], -9);
        let record = Record::load(&dir, 3).unwrap();
        let (_, w, h, pixels) = Record::load_card(&dir, 3).unwrap();
        assert_eq!((w, h), (1, 2));
        assert_eq!(pixels, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(
            record.checkpoint(&scripts).unwrap().registers,
            slot.registers
        );
        assert!(Record::load(&dir, 100).is_err());
        for at in [0, 10, 14, 18, 22, 26, 28, 30] {
            bytes[at] ^= 1;
            fs::write(&path, &bytes).unwrap();
            assert!(Record::load(&dir, 3).is_err());
            bytes[at] ^= 1;
        }
        for len in [5, bytes.len() - 1] {
            fs::write(&path, &bytes[..len]).unwrap();
            assert!(slot_checkpoint(&dir, 3, &scripts).is_err());
        }
        bytes[base + 0xc05] = b'x';
        fs::write(&path, &bytes).unwrap();
        assert!(slot_checkpoint(&dir, 3, &scripts).is_err());
        bytes[base + 0xc05] = b'S';
        for offset in [0u32, 5, u32::MAX] {
            bytes[2..6].copy_from_slice(&offset.to_le_bytes());
            fs::write(&path, &bytes).unwrap();
            assert!(slot_checkpoint(&dir, 3, &scripts).is_err());
        }
        drop(scripts);
        fs::remove_file(path).unwrap();
        fs::remove_file(dir.join("script.iga")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}

#[test]
fn record_keeps_parallel_history_choice_and_actor_fields_separate() {
    let mut data = vec![0; RECORD_SIZE as usize].into_boxed_slice();
    data[4] = 7;
    data[0x14d4] = 250;
    for (i, v) in (*b"tnv").into_iter().enumerate() {
        data[0x14d8 + 249 * 256 + i * 65536] = v;
    }
    data[0x3291c] = 255;
    data[0x3291d] = 4;
    data[0x3270a + 3 * 128] = b'a';
    data[0x32918..0x3291c].copy_from_slice(&1234u32.to_le_bytes());
    data[0xa05] = b'f';
    data[0x121c..0x121e].copy_from_slice(&(-31i16).to_le_bytes());
    data[0x1230] = 55;
    data[0x123b] = 75;
    data[0x13a4 + 9] = 35;
    data[0x14c8 + 9] = 1;
    for (plane, value) in [-16i16, 40, 30, 52, 91, 42, 30, 52].into_iter().enumerate() {
        let at = 0x13ae + plane * 20 + 18;
        data[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    data[0x1474..0x1478].copy_from_slice(&300u32.to_le_bytes());
    data[0x149c] = 192;
    data[0x14c4] = 2;
    for (pair, v) in data[0x32924..]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip([2024u16, 2, 29, 23, 59, 58])
    {
        *pair = v.to_le_bytes();
    }
    let record = Record::parse(data).unwrap();
    assert_eq!(record.state(), 7);
    assert_eq!(record.history(249).unwrap(), [b"t", b"n", b"v"]);
    assert_eq!(record.choice_group(), 255);
    assert_eq!(record.choice(3).unwrap(), (1234, b"a".as_slice()));
    assert_eq!(record.actor(9).unwrap(), (b"f".as_slice(), -31, 55, 75));
    assert_eq!(
        record.stage().icons[9],
        crate::scene::Icon {
            kind: 35,
            active: true,
            destination: [-16, 40, 30, 52],
            source: [91, 42, 30, 52],
            interval: 300,
            alpha: 192,
            cycles: 2
        }
    );
    assert_eq!(record.timestamp(), [2024, 2, 29, 23, 59, 58]);
    assert!(record.history(250).is_err() && record.choice(4).is_err() && record.actor(10).is_err());
    let mut data = record.bytes;
    data[0x3291d] = 5;
    assert!(Record::parse(data.clone()).is_err());
    data[0x3291d] = 4;
    data[0x14d4] = 251;
    assert!(Record::parse(data.clone()).is_err());
    data[0x14d4] = 250;
    data[0x14d8..0x15d8].fill(1);
    assert!(Record::parse(data).is_err());
}
