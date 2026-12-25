//! Spring Script.dll: configuration at 1006FD58, not the per-slot record.
use shinki_emu_sdk::{resolve_game_file, storage::replace_file};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

#[path = "settings.rs"]
pub mod settings;

pub const CONFIG_SIZE: usize = 0x10ad4;
const COLLECTION: usize = 0xd3;
const FLAGS: usize = 0x14b;
const CHOICES: usize = 0x65f;
const READ: usize = 0xa5f;
const LAST_PAGE: usize = 0x10aa0;
const LAST_SLOT: usize = 0x10aa4;
const SCRIPT_FLAGS: usize = 0x10aa8;
const MOVIES: usize = 0x10a60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Movie {
    Opening,
    Second,
}

impl Movie {
    pub fn decode(id: u32) -> Option<Self> {
        match id {
            0 => Some(Self::Opening),
            1 => Some(Self::Second),
            _ => None,
        }
    }
    pub fn path(self) -> &'static str {
        match self {
            Self::Opening => "video/op.mpg",
            Self::Second => "video/uro_op2.mpg",
        }
    }
}

// Spring Script.dll, 1001C880. Read the original sparse table without
// loading the plugin or renumbering holes in the native 45 x 10 layout.
pub struct Gallery {
    names: Vec<(usize, Vec<u8>)>,
}
impl Gallery {
    pub(crate) fn name(&self, index: usize) -> Option<&[u8]> {
        self.names
            .binary_search_by_key(&index, |entry| entry.0)
            .ok()
            .map(|i| self.names[i].1.as_slice())
    }
    pub fn load(root: &Path) -> io::Result<Self> {
        use std::io::{Seek, SeekFrom};
        let path =
            resolve_game_file(root, "plugin/Script.dll").map_err(|_| io::ErrorKind::NotFound)?;
        let mut file = fs::File::open(path)?;
        let mut strings = [0; 0x2e0];
        let mut pointers = [0; 450 * 4];
        file.seek(SeekFrom::Start(0x62820))?;
        file.read_exact(&mut strings)?;
        file.seek(SeekFrom::Start(0x6c960))?;
        file.read_exact(&mut pointers)?;
        Self::parse(&strings, &pointers).ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    fn parse(strings: &[u8], pointers: &[u8; 450 * 4]) -> Option<Self> {
        let mut names = Vec::new();
        for (index, &bytes) in pointers.as_chunks::<4>().0.iter().enumerate() {
            let pointer = u32::from_le_bytes(bytes);
            if pointer == 0 {
                continue;
            }
            let tail = strings.get(pointer.checked_sub(0x10063420)? as usize..)?;
            let name = &tail[..tail.iter().take(256).position(|&c| c == 0)?];
            if !name.ends_with(b".bmp") || !name.is_ascii() {
                return None;
            }
            names.push((index, name.to_vec()));
        }
        (!names.is_empty()).then_some(Self { names })
    }

    pub fn observe(&self, state: &mut State, image: crate::scene::GalleryImage) {
        let (name, value) = match image {
            crate::scene::GalleryImage::Foreground(i) => {
                (&state.stage.actors[usize::from(i)].name, 2)
            }
            _ => (&state.stage.background, 1),
        };
        if let Some((index, _)) = self
            .names
            .iter()
            .find(|(_, n)| n.eq_ignore_ascii_case(name))
        {
            state.bytes[0x15f + index] = value;
        }
    }
}

impl State {
    // 1001E160 checks the first opening's flag before the configured disable bit.
    pub fn begin_movie(&self, movie: Movie, mode: &mut Playback) -> Option<bool> {
        if self.bytes[MOVIES] == 0 {
            if *mode == Playback::Skip {
                *mode = Playback::Manual;
            }
        } else if *mode == Playback::Skip {
            return None;
        }
        (self.bytes[0xcf] == 0).then_some(self.bytes[MOVIES + movie as usize] != 0)
    }
    pub fn finish_movie(&mut self, movie: Movie) {
        self.bytes[MOVIES + movie as usize] = 1;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Collect(u8, u8),
    Unlock(u8),
    Section(u8, u8),
    Display(u8),
    Chapter(u8),
    AppendRow(u8, u8),
    ListField(u8, u8, u8),
    SetAnswer(u8, u8),
    ResetAnswers,
    StopSkip,
    TestAnswer(u8, i8, usize),
    TestInput(u8, u8, usize),
    Branch(u8, usize),
    ScriptFlag(u8, u8),
    SaveConfig,
}

impl Command {
    pub fn decode(record: &[u8]) -> Option<Self> {
        Some(match *record {
            [0x1e, 4, row @ 0..4, column @ 0..30] => Self::Collect(row, column),
            [0x21, 4, id @ 0..12, 0] => Self::Unlock(id),
            [0x33, 4, a, b] => Self::Section(a, b),
            [0x40, 4, mode, _] => Self::Display(mode),
            [0xb8, 4, 0, chapter] => Self::Chapter(chapter),
            [0xb9, 4, left, right] => Self::AppendRow(left, right),
            [0xba, 4, _, _] => Self::StopSkip,
            [tag @ (0x66..=0x6b | 0x6e | 0x7b..=0x7d), 4, id, value] => {
                Self::ListField(tag, id, value)
            }
            [0x5b, 4, id @ 0..=20, value] => Self::ListField(0x5b, id, value),
            [tag @ (0x78 | 0x79), 4, value, _] => Self::ListField(tag, 0, value),
            [0x59, 4, _, value] => Self::ListField(0x59, 0, value),
            [0x64, 8, index @ 0..5, value, a, b, c, d] => {
                Self::TestInput(index, value, u32::from_le_bytes([a, b, c, d]) as usize)
            }
            [0x5e, 4, _, _] => Self::ResetAnswers,
            [0x61, 4, index @ 0..20, value] => Self::SetAnswer(index, value),
            [0x5f, 8, index @ 0..20, value, a, b, c, d] => Self::TestAnswer(
                index,
                value as i8,
                u32::from_le_bytes([a, b, c, d]) as usize,
            ),
            [0x3b, 8, id @ 0..12, 0, a, b, c, d] => {
                Self::Branch(id, u32::from_le_bytes([a, b, c, d]) as usize)
            }
            [0x36, 4, index @ 0..44, value] => Self::ScriptFlag(index, value),
            [0x57, 4, 0, 0] => Self::SaveConfig,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Default)]
pub struct Display {
    pub section: [u8; 2],
    pub current: u8,
    pub pending: u8,
    pub background: u8,
}

#[derive(Clone)]
pub struct State {
    bytes: Box<[u8]>,
    section: [u8; 2],
    pub display: Display,
    pub chapter: u8,
    rows: Vec<[u8; 2]>,
    pub answers: [u8; 20],
    pub answer_context: [u8; 18],
    pub input: [u8; 5],
    pub lists: Box<SlotLists>,
    pub effects: [Vec<u8>; 2],
    pub stage: Box<crate::scene::Stage>,
    pub visible: Option<Box<crate::scene::Stage>>,
}
impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OmegaState")
            .field("section", &self.section)
            .finish_non_exhaustive()
    }
}
impl Default for State {
    fn default() -> Self {
        // 10008470: 49 dwords for sliders, followed by the window opacity.
        let mut bytes = vec![0; CONFIG_SIZE].into_boxed_slice();
        for word in bytes[4..0xc8].as_chunks_mut::<4>().0 {
            word[0] = 50;
        }
        bytes[0xc] = 30;
        bytes[0xc8] = 60;
        bytes[0xcd] = 1;
        Self {
            bytes,
            section: [0; 2],
            display: Display::default(),
            chapter: 0,
            rows: Vec::new(),
            answers: [0; 20],
            answer_context: [0; 18],
            input: [0; 5],
            lists: Box::default(),
            effects: Default::default(),
            stage: Box::default(),
            visible: None,
        }
    }
}

fn existing(dir: &Path) -> io::Result<Option<std::path::PathBuf>> {
    match dir.join("config.dat").symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_file() || meta.len() != CONFIG_SIZE as u64 => {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(_) => {}
    }
    let path = resolve_game_file(dir, "config.dat").map_err(|_| io::ErrorKind::InvalidData)?;
    if path.canonicalize()?.parent() != Some(dir.canonicalize()?.as_path()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(path))
}

impl State {
    pub fn load(dir: &Path) -> io::Result<Self> {
        let Some(path) = existing(dir)? else {
            return Ok(Self::default());
        };
        let mut bytes = vec![0; CONFIG_SIZE].into_boxed_slice();
        fs::File::open(path)?.read_exact(&mut bytes)?;
        Ok(Self {
            bytes,
            section: [0; 2],
            display: Display::default(),
            chapter: 0,
            rows: Vec::new(),
            answers: [0; 20],
            answer_context: [0; 18],
            input: [0; 5],
            lists: Box::default(),
            effects: Default::default(),
            stage: Box::default(),
            visible: None,
        })
    }
    pub fn persist(&self, private_dir: &Path) -> io::Result<()> {
        if !private_dir.is_absolute()
            || !private_dir.symlink_metadata()?.is_dir()
            || private_dir.parent().is_none()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if let Some(path) = existing(private_dir)? {
            replace_file(&path, &self.bytes, None)
        } else {
            shinki_emu_sdk::storage::stage_bytes(private_dir, &self.bytes, None)?
                .persist_noclobber(private_dir.join("config.dat"))
                .map(|_| ())
                .map_err(|e| e.error)
        }
    }
    /// The caller owns this private directory and validates script identity
    /// and resumability before replacing either a manual or a quick slot.
    pub fn commit_slot(
        &mut self,
        dir: &Path,
        id: u8,
        record: &crate::save::Record,
        rgba: &[u8],
        validate: impl FnMut(&crate::save::Record) -> io::Result<()>,
    ) -> io::Result<()> {
        self.commit_slot_inner(dir, id, record, rgba, validate, || Ok(()))
    }

    fn commit_slot_inner(
        &mut self,
        dir: &Path,
        id: u8,
        record: &crate::save::Record,
        rgba: &[u8],
        mut validate: impl FnMut(&crate::save::Record) -> io::Result<()>,
        before_config: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        use shinki_emu_sdk::storage::stage_bytes;
        if id >= 100
            || !dir.is_absolute()
            || dir.parent().is_none()
            || !dir.symlink_metadata()?.is_dir()
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let dir = dir.canonicalize()?;
        let leaf = format!("savedata{id:02}.dat");
        let path = dir.join(&leaf);
        validate(record)?;
        let old = match path.symlink_metadata() {
            Ok(meta) => {
                if !meta.is_file() || meta.len() > 54 + 1280 * 720 * 4 + 0x32930 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let safe =
                    resolve_game_file(&dir, &leaf).map_err(|_| io::ErrorKind::InvalidData)?;
                if safe.canonicalize()?.parent() != Some(dir.as_path()) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let previous = crate::save::Record::load(&dir, u32::from(id))?;
                validate(&previous)?;
                let mut bytes = Vec::with_capacity(meta.len() as usize);
                fs::File::open(safe)?
                    .take(meta.len() + 1)
                    .read_to_end(&mut bytes)?;
                if bytes.len() as u64 != meta.len() || bytes.len() < 54 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let base = u32::from_le_bytes(bytes[2..6].try_into().unwrap()) as usize;
                if base + 0x32930 != bytes.len() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Some((bytes, meta.modified()?))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let cfg = existing(&dir)?;
        let file = record.encode_with_preview(142, 80, rgba)?;
        let staged = stage_bytes(&dir, &file, None)?;
        let previous: [u8; 8] = self.bytes[LAST_PAGE..SCRIPT_FLAGS].try_into().unwrap();
        self.remember_save(id)?;
        let result = (|| {
            let config = stage_bytes(&dir, &self.bytes, None)?;
            if old.is_some() {
                staged.persist(&path)
            } else {
                staged.persist_noclobber(&path)
            }
            .map_err(|e| e.error)?;
            let committed = before_config().and_then(|()| {
                if let Some(target) = cfg {
                    config.persist(target)
                } else {
                    config.persist_noclobber(dir.join("config.dat"))
                }
                .map_err(|e| e.error)
            });
            if let Err(error) = committed {
                let undo = match old {
                    Some((bytes, time)) => replace_file(&path, &bytes, Some(time)),
                    None => fs::remove_file(&path),
                };
                undo.map_err(|e| {
                    io::Error::other(format!(
                        "Omega config commit: {}; slot rollback: {e}",
                        error
                    ))
                })?;
                return Err(error);
            }
            Ok(())
        })();
        if result.is_err() {
            self.bytes[LAST_PAGE..SCRIPT_FLAGS].copy_from_slice(&previous);
        }
        result
    }

    pub(crate) fn config_bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn can_skip(&self, id: u16) -> bool {
        match self.bytes[3] {
            0 => self.read(id),
            1 => true,
            _ => false,
        }
    }

    pub fn slot_selection(&self) -> io::Result<(u8, Option<u8>)> {
        let page = u32::from_le_bytes(self.bytes[LAST_PAGE..LAST_SLOT].try_into().unwrap());
        let selected = u32::from_le_bytes(self.bytes[LAST_SLOT..SCRIPT_FLAGS].try_into().unwrap());
        if page >= 10 || selected > 100 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok((page as u8, selected.checked_sub(1).map(|i| i as u8)))
    }
    pub fn remember_save(&mut self, id: u8) -> io::Result<()> {
        if id >= 100 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.bytes[LAST_PAGE..LAST_SLOT].copy_from_slice(&u32::from(id / 10).to_le_bytes());
        let marker = if id == 0 { 0 } else { u32::from(id) + 1 };
        self.bytes[LAST_SLOT..SCRIPT_FLAGS].copy_from_slice(&marker.to_le_bytes());
        Ok(())
    }
    pub fn overlay_enabled(&self) -> bool {
        self.bytes[0xd0] == 0
    }
    pub fn shake_enabled(&self) -> bool {
        // 1001DFC0: byte_1006FE29, nine bytes after window opacity.
        self.bytes[0xd1] == 0
    }
    pub fn window_alpha(&self) -> u8 {
        let percent = u32::from_le_bytes(self.bytes[0xc8..0xcc].try_into().unwrap());
        (255 * percent.min(100) / 100) as u8
    }
    pub fn stop_voice_on_advance(&self) -> bool {
        self.bytes[0xcd] == 1
    }

    pub fn auto_delay_ms(&self) -> u32 {
        let speed = u32::from_le_bytes(self.bytes[8..12].try_into().unwrap());
        30 * 100u32.saturating_sub(speed)
    }
    pub fn track_effect(&mut self, cmd: crate::audio::Command<'_>) {
        use crate::audio::Command;
        let (index, name) = match cmd {
            Command::Effect { channel, stem, .. } => (channel, stem),
            Command::StopEffect { channel, .. } => (channel, &[][..]),
            _ => return,
        };
        if let Some(dst) = self.effects.get_mut(usize::from(index)) {
            dst.clear();
            dst.extend_from_slice(name);
        }
    }
    pub fn restore_progress(&mut self, slot: &crate::save::Record) {
        for (dst, src) in self.effects.iter_mut().zip(slot.effects()) {
            dst.clear();
            dst.extend_from_slice(src);
        }
        self.section = slot.section();
        self.display = slot.display();
        self.chapter = slot.chapter();
        self.rows.clear();
        self.rows.extend(slot.rows());
        self.answers = slot.answers();
        self.answer_context = slot.answer_context();
        self.input = slot.branch_fields();
        SlotLists::copy_fields(&mut self.lists.0, slot.lists());
        self.lists.1 = slot.list_header();
    }
    pub fn selector(&self) -> u8 {
        self.answer_context[16]
    }
    pub fn rows(&self) -> &[[u8; 2]] {
        &self.rows
    }
    // 10021E14..10021E4B: commit pending fields only on presentation.
    pub fn present(&mut self) {
        self.display.section = self.section;
        self.display.current = u8::from(self.display.pending != 0);
        self.display.background = u8::from(self.stage.mode != 0);
        if let Some(visible) = &mut self.visible {
            visible.clone_from(&self.stage);
        } else {
            self.visible = Some(self.stage.clone());
        }
    }

    pub fn new_session(&self) -> Self {
        let mut state = Self::default();
        state.bytes.copy_from_slice(&self.bytes);
        state
    }

    pub fn section(&self) -> [u8; 2] {
        self.section
    }
    pub fn unlocked(&self, id: u8) -> bool {
        id < 12 && self.bytes[FLAGS + usize::from(id)] == 1
    }
    pub fn collected(&self, row: u8, column: u8) -> bool {
        row < 4
            && column < 30
            && self.bytes[COLLECTION + usize::from(row) * 30 + usize::from(column)] != 0
    }
    pub fn selected(&self, group: u8, index: usize) -> bool {
        index < 4 && self.bytes[CHOICES + 4 * usize::from(group) + index] != 0
    }

    // 100237D6 uses a one-based selection and a base one byte before CHOICES.
    pub fn record_choice(
        &mut self,
        group: u8,
        index: usize,
        label: &[u8],
    ) -> io::Result<([u8; 136], usize)> {
        if index >= 4 || label.len() >= 128 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut row = [0; 136];
        row[..4].copy_from_slice(b"\x81\xa6\x81\x40");
        row[4..4 + label.len()].copy_from_slice(label);
        row[4 + label.len()..8 + label.len()].copy_from_slice(b"\x81\x40\x81\xa6");
        self.bytes[CHOICES + 4 * usize::from(group) + index] = 1;
        Ok((row, label.len() + 8))
    }
    pub fn read(&self, id: u16) -> bool {
        self.bytes[READ + usize::from(id)] != 0
    }
    pub fn mark_read(&mut self, id: u16) {
        self.bytes[READ + usize::from(id)] = 1;
    }
    pub fn apply(&mut self, command: Command, next: &mut usize) -> io::Result<bool> {
        match command {
            Command::Collect(row, column) if row < 4 && column < 30 => {
                self.bytes[COLLECTION + usize::from(row) * 30 + usize::from(column)] = 1
            }
            Command::Unlock(id) if id < 12 => {
                self.bytes[FLAGS + usize::from(id)] = 1;
                return Ok(true);
            }
            Command::Section(a, b) => self.section = [a, b],
            Command::Display(2) => {
                self.display.background = 0;
                self.stage.mode = 0;
                if let Some(stage) = &mut self.visible {
                    stage.mode = 0;
                }
            }
            Command::Display(value) => {
                self.display.current = value;
                self.display.pending = value;
            }
            Command::Chapter(chapter) => self.chapter = chapter,
            Command::ListField(tag, id, value) => self.lists.update(tag, id, value)?,
            Command::ResetAnswers => {
                // 1001F260 preserves +6493 (selector), +6517 (mode) and +6528.
                self.answers.fill(0);
                self.answer_context[..2].fill(0);
                self.answer_context[7..11].fill(0);
                self.answer_context[15] = 0;
                self.answer_context[17] = 0;
            }
            Command::SetAnswer(i, value) if i < 20 => self.answers[usize::from(i)] = value,
            Command::TestInput(i, value, target) if i < 5 => {
                if self.input[usize::from(i)] == value {
                    *next = target;
                }
            }
            Command::TestAnswer(i, value, target) if i < 20 => {
                // 1001F160 uses movzx for the stored byte, movsx for the operand.
                if i16::from(self.answers[usize::from(i)]) == i16::from(value) {
                    *next = target;
                }
            }
            Command::AppendRow(left, right) if self.rows.len() < crate::save::MAX_ROWS => {
                self.rows.push([left, right]);
            }
            Command::Branch(id, target) if id < 12 => {
                if self.unlocked(id) {
                    *next = target;
                }
            }
            Command::ScriptFlag(index, value) if index < 44 => {
                self.bytes[SCRIPT_FLAGS + usize::from(index)] = value
            }
            Command::SaveConfig => return Ok(true),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_unknown_bytes_and_rejects_truncated_overwrite() {
        let dir = std::env::temp_dir().join(format!("ig-config-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("config.dat");
        let mut expected = vec![0; CONFIG_SIZE];
        expected[0x15e] = 0xa5;
        fs::write(&path, &expected).unwrap();
        let mut state = State::load(&dir).unwrap();
        let mut next = 0;
        state.apply(Command::Collect(3, 29), &mut next).unwrap();
        assert!(state.apply(Command::Unlock(11), &mut next).unwrap());
        state.mark_read(65535);
        state.persist(&dir).unwrap();
        expected[0x14a] = 1;
        expected[0x156] = 1;
        expected[0x10a5e] = 1;
        assert!(fs::read(&path).unwrap() == expected);
        fs::write(&path, b"short").unwrap();
        assert!(State::load(&dir).is_err());
        assert!(state.persist(&dir).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"short");
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    #[ignore = "read-only O1 configuration sample"]
    fn local_samples_omega_config_layout() {
        let dir = std::path::PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap())
            .join("FLOWERS 春篇/save_chs");
        let state = State::load(&dir).unwrap();
        assert!(state.bytes.as_ref() == fs::read(dir.join("config.dat")).unwrap());
        let gallery = Gallery::load(dir.parent().unwrap()).unwrap();
        let mut clean = State::default();
        for (i, name) in &gallery.names {
            clean.stage.background = name.to_ascii_uppercase();
            gallery.observe(&mut clean, crate::scene::GalleryImage::Background);
            assert_eq!(clean.bytes[0x15f + i], 1);
        }
        assert_eq!(
            clean.bytes[0x15f..0x15f + 450]
                .iter()
                .filter(|&&v| v != 0)
                .count(),
            61
        );
    }
}

/// 10022090: the voice and unvoiced timeout are exclusive, not additive.
#[derive(Default)]
pub struct ClickWait {
    elapsed: u64,
    last_frame: u64,
    frame: u8,
}

impl ClickWait {
    pub fn auto_ready(elapsed_ms: u64, delay_ms: u32, voice: Option<bool>) -> bool {
        voice.map_or(elapsed_ms > u64::from(delay_ms), |playing| !playing)
    }

    pub fn tick(
        &mut self,
        delta_ms: u32,
        automatic: bool,
        delay_ms: u32,
        voice: Option<bool>,
    ) -> bool {
        self.elapsed = self.elapsed.saturating_add(u64::from(delta_ms));
        if self.elapsed - self.last_frame > 50 {
            self.frame = (self.frame + 1) % 29;
            self.last_frame = self.elapsed;
        }
        automatic && Self::auto_ready(self.elapsed, delay_ms, voice)
    }
    pub fn frame(&self) -> u8 {
        self.frame
    }
}

#[test]
fn click_wait_uses_strict_time_thresholds_and_voice_completion() {
    let delay = State::default().auto_delay_ms();
    let mut wait = ClickWait::default();
    assert!(!wait.tick(50, true, delay, None));
    assert_eq!(wait.frame(), 0);
    assert!(!wait.tick(1, true, delay, None));
    assert_eq!(wait.frame(), 1);
    assert!(!wait.tick(1449, true, delay, None));
    assert!(wait.tick(1, true, delay, None));
    let mut voiced = ClickWait::default();
    assert!(!voiced.tick(2000, true, delay, Some(true)));
    assert!(!voiced.tick(0, false, delay, Some(false)));
    assert!(voiced.tick(0, true, delay, Some(false)));
    let mut looped = ClickWait::default();
    for _ in 0..29 {
        assert!(!looped.tick(51, false, delay, None));
    }
    assert_eq!(looped.frame(), 0);
}

#[test]
fn last_choice_does_not_touch_first_read_flag() {
    let mut s = State::default();
    assert!(s.record_choice(255, 4, b"x").is_err());
    assert!(s.record_choice(255, 3, &[1; 128]).is_err());
    assert!(!s.selected(255, 3));
    s.record_choice(255, 3, &[1; 127]).unwrap();
    assert!(s.selected(255, 3));
    assert_eq!(s.config_bytes()[READ - 1], 1);
    assert!(!s.read(0));
}

#[test]
fn dialogue_uses_configured_delay_only_without_voice() {
    let mut state = State::default();
    state.bytes[8..12].copy_from_slice(&90u32.to_le_bytes());
    let delay = state.auto_delay_ms();
    assert!(!ClickWait::auto_ready(300, delay, None));
    assert!(ClickWait::auto_ready(301, delay, None));
    assert!(ClickWait::auto_ready(1, delay, Some(false)));
    assert!(!ClickWait::auto_ready(301, delay, Some(true)));
    state.bytes[0xcd] = 0;
    assert!(!state.stop_voice_on_advance());
    state.bytes[0xcd] = 1;
    assert!(state.stop_voice_on_advance());
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Playback {
    #[default]
    Manual,
    Skip,
    Auto,
}
impl Playback {
    pub fn button(&mut self, x: f32, y: f32) -> bool {
        if !(701.0..717.0).contains(&y) {
            return false;
        }
        let mode = if (772.0..802.0).contains(&x) {
            Self::Skip
        } else if (814.0..854.0).contains(&x) {
            Self::Auto
        } else {
            return false;
        };
        *self = if *self == mode { Self::Manual } else { mode };
        true
    }
    pub fn skipping(&mut self, state: &State, id: u16) -> bool {
        if *self != Self::Skip {
            return false;
        }
        if state.can_skip(id) {
            return true;
        }
        *self = Self::Manual;
        false
    }
}

#[test]
fn playback_modes_are_exclusive_and_skip_stops_on_unread() {
    let mut state = State::default();
    state.bytes[3] = 0;
    state.mark_read(7);
    let mut mode = Playback::default();
    assert!(!mode.button(802., 701.));
    assert!(!mode.button(814., 717.));
    assert!(mode.button(814., 701.));
    assert_eq!(mode, Playback::Auto);
    assert!(mode.button(772., 701.));
    assert!(mode.skipping(&state, 7));
    assert!(!mode.skipping(&state, 8));
    assert_eq!(mode, Playback::Manual);
    state.bytes[3] = 1;
    assert!(mode.button(801., 716.));
    assert!(mode.skipping(&state, 8));
    assert!(mode.button(801., 716.));
    assert_eq!(mode, Playback::Manual);
}

#[test]
fn script_flags_preserve_byte_values_and_neighboring_config() {
    let mut state = State::default();
    state.bytes[SCRIPT_FLAGS - 1] = 123;
    let mut next = 0;
    for (index, value) in [(0, 128), (43, 255)] {
        let command = Command::decode(&[0x36, 4, index, value]).unwrap();
        assert!(!state.apply(command, &mut next).unwrap());
    }
    assert_eq!(state.config_bytes()[0x10aa7..0x10aa9], [123, 128]);
    assert_eq!(state.config_bytes()[CONFIG_SIZE - 1], 255);
    assert!(Command::decode(&[0x36, 4, 44, 1]).is_none());
    assert!(state.apply(Command::ScriptFlag(44, 1), &mut next).is_err());
}

#[test]
fn omega_save_marker_uses_one_based_card_but_zero_for_quick_save() {
    let mut state = State::default();
    state.bytes[SCRIPT_FLAGS] = 42;
    state.remember_save(99).unwrap();
    assert_eq!(state.slot_selection().unwrap(), (9, Some(99)));
    assert_eq!(
        &state.config_bytes()[LAST_PAGE..=SCRIPT_FLAGS],
        &[9, 0, 0, 0, 100, 0, 0, 0, 42]
    );
    assert!(state.remember_save(100).is_err());
    state.remember_save(0).unwrap();
    assert_eq!(state.slot_selection().unwrap(), (0, None));
    state.bytes[LAST_PAGE] = 10;
    assert!(state.slot_selection().is_err());
}

#[test]
fn omega_commit_rejects_mismatched_existing_slot_and_preserves_marker() -> io::Result<()> {
    use crate::save::Record;
    let dir = std::env::temp_dir().join(format!("ig-omega-commit-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let mut state = State::default();
    let mut data = vec![0; 0x32930].into_boxed_slice();
    data[4] = 3;
    data[0xc05..0xc08].copy_from_slice(b"a.s");
    let record = Record::parse(data)?;
    let image = vec![0; 142 * 80 * 4];
    let check = |r: &Record| {
        if r.script() == b"a.s" {
            Ok(())
        } else {
            Err(io::ErrorKind::InvalidData.into())
        }
    };
    state.commit_slot(&dir, 99, &record, &image, check)?;
    assert_eq!(State::load(&dir)?.slot_selection()?, (9, Some(99)));
    let path = dir.join("savedata99.dat");
    let mut file = fs::read(&path)?;
    file[54 + image.len() + 0xc05] = b'b';
    fs::write(&path, &file)?;
    assert!(state.commit_slot(&dir, 99, &record, &image, check).is_err());
    assert_eq!(fs::read(&path)?, file);
    assert!(state.commit_slot(&dir, 0, &record, &[], check).is_err());
    assert_eq!(state.slot_selection()?, (9, Some(99)));
    state.commit_slot(&dir, 0, &record, &image, check)?;
    assert_eq!(State::load(&dir)?.slot_selection()?, (0, None));
    assert_eq!(Record::load(&dir, 0)?.script(), b"a.s");
    fs::remove_dir_all(dir)
}

#[test]
fn failed_omega_config_commit_restores_previous_slot_and_page() -> io::Result<()> {
    use crate::save::Record;
    let dir = std::env::temp_dir().join(format!("omega-rollback-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let mut bytes = vec![0; 0x32930].into_boxed_slice();
    bytes[4] = 3;
    bytes[0xc05..0xc08].copy_from_slice(b"a.s");
    let record = Record::parse(bytes)?;
    let path = dir.join("savedata21.dat");
    let cfg = dir.join("config.dat");
    let image = vec![1; 142 * 80 * 4];
    let old = record.encode_with_preview(142, 80, &vec![2; image.len()])?;
    let mut state = State::default();
    state.remember_save(17)?;
    for replacing in [false, true] {
        if replacing {
            fs::write(&path, &old)?;
        }
        let result = state.commit_slot_inner(
            &dir,
            21,
            &record,
            &image,
            |_| Ok(()),
            || {
                assert_eq!(Record::load_card(&dir, 21)?.3, image);
                fs::write(&cfg, b"other writer")
            },
        );
        assert!(result.is_err());
        assert_eq!(state.slot_selection()?, (1, Some(17)));
        assert_eq!(fs::read(&cfg)?, b"other writer");
        fs::remove_file(&cfg)?;
        if replacing {
            assert_eq!(fs::read(&path)?, old);
        } else {
            assert!(!path.try_exists()?);
        }
    }
    fs::remove_dir_all(dir)
}

#[test]
fn movie_skip_is_gated_by_opening_and_per_movie_completion() {
    let mut state = State::default();
    let mut mode = Playback::Skip;
    assert_eq!(state.begin_movie(Movie::Opening, &mut mode), Some(false));
    assert_eq!(mode, Playback::Manual);
    state.finish_movie(Movie::Opening);
    assert_eq!(state.config_bytes()[0x10a60..0x10a62], [1, 0]);
    assert_eq!(state.begin_movie(Movie::Opening, &mut mode), Some(true));
    assert_eq!(state.begin_movie(Movie::Second, &mut mode), Some(false));
    mode = Playback::Skip;
    assert_eq!(state.begin_movie(Movie::Second, &mut mode), None);
    mode = Playback::Manual;
    state.bytes[0xcf] = 1;
    assert_eq!(state.begin_movie(Movie::Opening, &mut mode), None);
}

#[test]
fn sparse_gallery_first_match_and_invalid_pointers() {
    let mut pointers = [0; 450 * 4];
    for i in [11, 40] {
        pointers[i * 4..i * 4 + 4].copy_from_slice(&0x10063420u32.to_le_bytes());
    }
    let table = Gallery::parse(b"example.bmp\0", &pointers).unwrap();
    let mut state = State::default();
    state.stage.background = b"Example.BMP".to_vec();
    table.observe(&mut state, crate::scene::GalleryImage::Background);
    assert_eq!(state.bytes[0x15f + 11], 1);
    assert_eq!(state.bytes[0x15f + 40], 0);
    state.stage.actors[9].name = b"example.bmp".to_vec();
    table.observe(&mut state, crate::scene::GalleryImage::Foreground(9));
    assert_eq!(state.bytes[0x15f + 11], 2);
    assert_eq!(state.bytes[0x15f + 40], 0);
    assert!(Gallery::parse(b"example.bmp", &pointers).is_none());
    pointers[..4].copy_from_slice(&1u32.to_le_bytes());
    assert!(Gallery::parse(b"example.bmp\0", &pointers).is_none());
}

// 100176E0/10017ED0 preserve both tables in script-object order.
#[derive(Clone)]
pub struct SlotLists(pub(crate) [u8; 0xe02], pub(crate) ListHeader);

#[derive(Clone, Default)]
pub(crate) struct ListHeader {
    pub mode: u8,
    pub flags: [u8; 21],
    pub pages: [u8; 2],
}
impl Default for SlotLists {
    fn default() -> Self {
        Self(
            [0; 0xe02],
            ListHeader {
                mode: 1,
                ..Default::default()
            },
        )
    }
}
impl SlotLists {
    // Both native directions skip the last byte of each second-list
    // column. The byte after its order column holds a separate count.
    pub(crate) fn copy_fields(dst: &mut [u8], src: &[u8]) {
        let mut start = 0;
        for gap in [0x900, 0xa00, 0xb01, 0xc01, 0xd01, 0xe01] {
            dst[start..gap].copy_from_slice(&src[start..gap]);
            start = gap + 1;
        }
    }
    fn update(&mut self, tag: u8, id: u8, value: u8) -> io::Result<()> {
        let i = usize::from(id);
        match tag {
            0x59 => self.1.mode = value,
            0x5b if i <= 20 => self.1.flags[i] = value,
            0x78 | 0x79 => self.1.pages[usize::from(tag - 0x78)] = value,
            0x7b..=0x7d => self.0[0xa02 + usize::from(tag - 0x7b) * 256 + i] = value,
            _ => return self.update_ordered(tag, id, value),
        }
        Ok(())
    }
    fn update_ordered(&mut self, tag: u8, id: u8, value: u8) -> io::Result<()> {
        let i = usize::from(id);
        let (field, order, changed) = match tag {
            0x66..=0x6b => (usize::from(tag - 0x66) * 256, 0x600, 0x701),
            0x6e => (0x801, 0x901, 0xd02),
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        self.0[field + i] = value;
        // 1001AB96 writes column 2 without marking the entry changed.
        if tag != 0x68 {
            self.0[changed + i] = 1;
        }
        if matches!(tag, 0x66 | 0x6e) {
            let count = order + 256;
            let n = usize::from(self.0[count]);
            // The native search includes the next unused slot except at 0 and 255.
            if n == 0 || n == 255 || !self.0[order..=order + n].contains(&id) {
                self.0[order + n] = id;
                self.0[count] = self.0[count].wrapping_add(1);
            }
        }
        Ok(())
    }
}

#[test]
fn list_restore_preserves_unserialized_last_cells() {
    let mut state = State::default();
    state.lists.update(0x6e, 255, 37).unwrap();
    let mut bytes = vec![0; 0x32930].into_boxed_slice();
    bytes[0x31fe5 + 254] = 42;
    bytes[0x31fe5 + 255] = 91;
    bytes[0x321e5] = 3;
    let slot = crate::save::Record::parse(bytes).unwrap();
    state.restore_progress(&slot);
    assert_eq!(state.lists.0[0x8ff], 42);
    assert_eq!(state.lists.0[0x900], 37);
    assert_eq!(state.lists.0[0xa01], 3);
    assert_eq!(state.lists.0[0xe01], 1);
}

#[test]
fn list_order_scans_next_cell_and_wraps_at_byte_limit() {
    let mut lists = SlotLists::default();
    for (tag, start) in [(0x66, 0x600), (0x6e, 0x901)] {
        lists.update(tag, 1, 1).unwrap();
        lists.update(tag, 0, 1).unwrap();
        assert_eq!(lists.0[start + 256], 1);
        for id in 2..=255 {
            lists.update(tag, id, 1).unwrap();
        }
        assert_eq!(lists.0[start + 256], 255);
        lists.update(tag, 1, 2).unwrap();
        assert_eq!(lists.0[start + 255], 1);
        assert_eq!(lists.0[start + 256], 0);
    }
}
