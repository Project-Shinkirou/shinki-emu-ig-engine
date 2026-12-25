use super::{
    NAME_BYTES, SlotTime, decode_time, invalid, offsets, open_slot, read_record, slot_size,
};
use crate::Revision;
use std::{fmt, fs::File, io, path::Path};

pub(super) const E2_MEMO: std::ops::Range<usize> = 0x1d52c4..0x1d53c4;

#[derive(Clone)]
pub struct Slot {
    revision: Revision,
    bytes: Vec<u8>,
    pub(super) memo_edited: bool,
}

impl fmt::Debug for Slot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Slot")
            .field("revision", &self.revision)
            .field("pc", &self.pc())
            .field("timestamp", &self.timestamp())
            .finish_non_exhaustive()
    }
}

/// Native parallel arrays. The byte and word fields retain their original bit patterns.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Layer<'a> {
    pub name: &'a [u8],
    pub attribute: u8,
    pub words: [u16; 2],
}

struct Layers {
    count: usize,
    names: usize,
    attributes: usize,
    words: [usize; 2],
    planes: usize,
}

fn layers(revision: Revision) -> Layers {
    match revision {
        Revision::E1 => Layers {
            count: 15,
            names: 0x7a35,
            attributes: 0x8964,
            words: [0x8974, 0x8992],
            planes: 0x9a78,
        },
        Revision::E2 => Layers {
            count: 10,
            names: 0x1d4c05,
            attributes: 0x1d5285,
            words: [0x1d5290, 0x1d52a4],
            planes: 0x1d5759,
        },
    }
}

fn name(bytes: &[u8], offset: usize) -> io::Result<&[u8]> {
    let field = &bytes[offset..offset + NAME_BYTES];
    let end = field.iter().position(|&v| v == 0).ok_or_else(invalid)?;
    Ok(&field[..end])
}

fn check_script(script: &[u8]) -> io::Result<()> {
    if script.is_empty()
        || script == b"."
        || script == b".."
        || script
            .iter()
            .any(|&v| matches!(v, 0..=31 | b'/' | b'\\' | b':'))
    {
        return Err(invalid());
    }
    Ok(())
}

// Do not zero trailing bytes: native fields can retain data after the first NUL.
fn put_name(bytes: &mut [u8], offset: usize, value: &[u8]) -> io::Result<()> {
    if value.len() >= NAME_BYTES || value.contains(&0) {
        return Err(invalid());
    }
    bytes[offset..offset + value.len()].copy_from_slice(value);
    bytes[offset + value.len()] = 0;
    Ok(())
}

impl Slot {
    pub fn new_e1(script: &[u8], pc: u32, time: SlotTime) -> io::Result<Self> {
        Self::new_record(Revision::E1, script, pc, time)
    }

    pub fn e1_image_name(&self, slot: usize, preload: bool) -> io::Result<&[u8]> {
        if self.revision != Revision::E1 || slot >= 10 {
            return Err(invalid());
        }
        name(
            &self.bytes,
            if preload { 0x81b5 } else { 0x7535 } + slot * NAME_BYTES,
        )
    }

    pub fn set_e1_image_name(
        &mut self,
        slot: usize,
        preload: bool,
        value: &[u8],
    ) -> io::Result<()> {
        if self.revision != Revision::E1 || slot >= 10 {
            return Err(invalid());
        }
        put_name(
            &mut self.bytes,
            if preload { 0x81b5 } else { 0x7535 } + slot * NAME_BYTES,
            value,
        )
    }

    pub fn set_e1_curtain(&mut self, chapter: u8) -> io::Result<()> {
        if self.revision != Revision::E1 {
            return Err(invalid());
        }
        self.bytes[0x9040] = chapter;
        Ok(())
    }

    pub fn set_e1_speaker_index(&mut self, index: u8) -> io::Result<()> {
        if self.revision != Revision::E1 || index > 49 {
            return Err(invalid());
        }
        self.bytes[0x905e] = index;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_e1_presentation(
        &mut self,
        state: &crate::control::State,
        bgm: &[u8],
        effect: &[u8],
        line: &[u8],
        speaker: &[u8],
        window: u8,
        color: u32,
    ) -> io::Result<()> {
        if self.revision != Revision::E1
            || state.config().revision() != Revision::E1
            || [bgm, effect, speaker]
                .iter()
                .any(|v| v.len() >= NAME_BYTES || v.contains(&0))
            || line.len() >= 256
            || line.contains(&0)
        {
            return Err(invalid());
        }
        let column = crate::backlog::e1_line_bytes(line, window == 1).map_err(|_| invalid())?;
        put_name(&mut self.bytes, 0x87e4, bgm)?;
        put_name(&mut self.bytes, 0x88e4, effect)?;
        put_name(&mut self.bytes, 0x8bbc, speaker)?;
        // 46C690 keeps a second text buffer with only the double-byte
        // body glyphs. Consume pairs atomically, including ASCII trail bytes.
        let plain = &mut self.bytes[0x89bc..0x8abc];
        plain.fill(0);
        let mut used = 0;
        let mut ruby = false;
        let mut src = line;
        while let Some((&byte, tail)) = src.split_first() {
            if byte > 0x80 {
                let pair = src.get(..2).ok_or_else(invalid)?;
                plain[used..used + 2].copy_from_slice(pair);
                used += 2;
                src = &src[2..];
            } else if byte == b'<' && ruby {
                let end = tail.iter().position(|&b| b == b'>').ok_or_else(invalid)?;
                src = &tail[end + 1..];
                ruby = false;
            } else {
                if byte == b'<' {
                    ruby = true;
                }
                src = tail;
            }
        }
        self.bytes[0x8abc..0x8bbc].fill(0);
        self.bytes[0x8abc..0x8abc + line.len()].copy_from_slice(line);
        self.bytes[0x89b0..0x89b4].copy_from_slice(&color.to_le_bytes());
        self.bytes[0x9056] = window;
        // 461AC0 saves the byte cursor minus two; 462850 adds two on load.
        self.bytes[0x9048..0x904c].copy_from_slice(&(line.len() as i32 - 2).to_le_bytes());
        self.bytes[0x904c] = column;
        state.store_e1(&mut self.bytes);
        Ok(())
    }

    /// E2 clears the entire staging record before populating it (437FE0).
    pub fn new_e2(script: &[u8], pc: u32, time: SlotTime) -> io::Result<Self> {
        Self::new_record(Revision::E2, script, pc, time)
    }

    fn new_record(revision: Revision, script: &[u8], pc: u32, time: SlotTime) -> io::Result<Self> {
        let mut slot = Self {
            memo_edited: false,
            revision,
            bytes: vec![0; slot_size(revision) as usize],
        };
        slot.set_position(script, pc)?;
        slot.set_timestamp(time)?;
        let start = layers(revision).planes;
        slot.bytes[start..start + 3 * 65536].fill(255);
        Ok(slot)
    }

    pub fn set_rgba_image(&mut self, rgba: &[u8]) -> io::Result<()> {
        if self.revision != Revision::E2 || rgba.len() != self.image().len() {
            return Err(invalid());
        }
        for (dest, src) in self
            .bytes
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(rgba.as_chunks::<4>().0)
        {
            *dest = [src[2], src[1], src[0], 0];
        }
        Ok(())
    }

    // Both revisions save the RECT immediately before six timestamp words.
    pub fn drawing_region(&self) -> [i32; 4] {
        let start = self.bytes.len() - 28;
        std::array::from_fn(|i| {
            let at = start + 4 * i;
            i32::from_le_bytes(self.bytes[at..at + 4].try_into().unwrap())
        })
    }
    pub fn set_drawing_region(&mut self, edges: [i32; 4]) {
        let start = self.bytes.len() - 28;
        for (dst, value) in self.bytes[start..start + 16]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(edges)
        {
            *dst = value.to_le_bytes();
        }
    }
    fn cursor_offset(&self) -> usize {
        match self.revision {
            Revision::E1 => 0x9058,
            Revision::E2 => 0x1d5754,
        }
    }
    pub fn text_cursor(&self) -> (i16, i16, u8) {
        let b = &self.bytes[self.cursor_offset()..];
        (
            i16::from_le_bytes([b[0], b[1]]),
            i16::from_le_bytes([b[2], b[3]]),
            b[4],
        )
    }
    pub fn set_text_cursor(&mut self, (x, y, breaks): (i16, i16, u8)) {
        let at = self.cursor_offset();
        let b = &mut self.bytes[at..];
        b[..2].copy_from_slice(&x.to_le_bytes());
        b[2..4].copy_from_slice(&y.to_le_bytes());
        b[4] = breaks;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_e2_presentation(
        &mut self,
        bgm: &[u8],
        effect: &[u8],
        line: &[u8],
        speaker: &[u8],
        window: u8,
        framed: bool,
        color: u32,
        state: &crate::control::State,
    ) -> io::Result<()> {
        if self.revision != Revision::E2
            || state.config().revision() != self.revision
            || [bgm, effect]
                .iter()
                .any(|s| s.len() >= 128 || s.contains(&0))
            || line.len() >= 256 || line.contains(&0)
            // 438124 clears 32 dwords; registers begin immediately at 1D5544.
            || speaker.len() >= NAME_BYTES || speaker.contains(&0)
        {
            return Err(invalid());
        }
        put_name(&mut self.bytes, 0x1d5105, bgm)?;
        put_name(&mut self.bytes, 0x1d5205, effect)?;
        for (start, field) in [(0x1d53c4, line), (0x1d54c4, speaker)] {
            self.bytes[start..start + field.len()].copy_from_slice(field);
            self.bytes[start + field.len()] = 0;
        }
        self.bytes[0x1d52b8..0x1d52bc].copy_from_slice(&color.to_le_bytes());
        self.bytes[0x1d5746] = state.subsection();
        self.bytes[0x1d5747] = state.section();
        self.bytes[0x1d5750] = framed.into();
        self.bytes[0x1d5752] = state.display_mode();
        self.bytes[0x1d5753] = window;
        Ok(())
    }

    /// Validates the structural record. Script membership and instruction boundaries
    /// belong to the caller, as neither can be inferred from a native slot alone.
    pub fn parse(revision: Revision, bytes: Vec<u8>) -> io::Result<Self> {
        if bytes.len() as u64 != slot_size(revision) {
            return Err(invalid());
        }
        let script = offsets(revision).script as usize;
        check_script(name(&bytes, script)?)?;
        name(&bytes, script - NAME_BYTES)?;
        name(&bytes, script + NAME_BYTES)?;
        let l = layers(revision);
        for i in 0..l.count {
            name(&bytes, l.names + i * NAME_BYTES)?;
        }
        if revision == Revision::E1 {
            for base in [0x7535, 0x81b5] {
                for i in 0..10 {
                    name(&bytes, base + i * NAME_BYTES)?;
                }
            }
        }
        if revision == Revision::E2 && !bytes[E2_MEMO].contains(&0) {
            return Err(invalid());
        }
        decode_time(&bytes[bytes.len() - 12..])?;
        Ok(Self {
            revision,
            bytes,
            memo_edited: false,
        })
    }

    pub fn load(dir: &Path, revision: Revision, id: u32) -> io::Result<Self> {
        Self::from_file(open_slot(dir, id, revision)?, revision)
    }

    pub(super) fn from_file(file: File, revision: Revision) -> io::Result<Self> {
        Self::parse(revision, read_record(file, slot_size(revision) as usize)?)
    }

    pub fn set_e2_memo(&mut self, text: &[u8]) -> io::Result<()> {
        if self.revision != Revision::E2 || text.len() >= 50 || text.contains(&0) {
            return Err(invalid());
        }
        let field = &mut self.bytes[E2_MEMO];
        field.fill(0);
        field[..text.len()].copy_from_slice(text);
        self.memo_edited = true;
        Ok(())
    }

    pub fn e2_memo(&self) -> Option<&[u8]> {
        if self.revision != Revision::E2 {
            return None;
        }
        self.bytes[E2_MEMO].split(|&b| b == 0).next()
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn script(&self) -> &[u8] {
        name(&self.bytes, offsets(self.revision).script as usize).unwrap()
    }

    pub fn pc(&self) -> u32 {
        let at = offsets(self.revision).pc as usize;
        u32::from_le_bytes(self.bytes[at..at + 4].try_into().unwrap())
    }

    pub fn set_position(&mut self, script: &[u8], pc: u32) -> io::Result<()> {
        check_script(script)?;
        let o = offsets(self.revision);
        put_name(&mut self.bytes, o.script as usize, script)?;
        let at = o.pc as usize;
        self.bytes[at..at + 4].copy_from_slice(&pc.to_le_bytes());
        Ok(())
    }

    pub fn state(&self) -> u8 {
        self.bytes[offsets(self.revision).pc as usize + 4]
    }

    pub fn set_state(&mut self, value: u8) {
        self.bytes[offsets(self.revision).pc as usize + 4] = value;
    }

    pub fn registers(&self) -> impl ExactSizeIterator<Item = i32> + '_ {
        let start = offsets(self.revision).registers as usize;
        self.bytes[start..start + self.revision.register_count() * 4]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&word| i32::from_le_bytes(word))
    }

    pub fn set_registers(&mut self, values: &[i32]) -> io::Result<()> {
        if values.len() != self.revision.register_count() {
            return Err(invalid());
        }
        let start = offsets(self.revision).registers as usize;
        for (word, value) in self.bytes[start..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(values)
        {
            *word = value.to_le_bytes();
        }
        Ok(())
    }

    pub fn timestamp(&self) -> SlotTime {
        decode_time(&self.bytes[self.bytes.len() - 12..]).unwrap()
    }

    pub fn set_timestamp(&mut self, time: SlotTime) -> io::Result<()> {
        let mut encoded = [0; 10];
        let words = [time.year, time.month, time.day, time.hour, time.minute];
        for (dst, word) in encoded.as_chunks_mut::<2>().0.iter_mut().zip(words) {
            *dst = word.to_le_bytes();
        }
        decode_time(&encoded)?;
        let start = self.bytes.len() - 12;
        self.bytes[start..start + 10].copy_from_slice(&encoded);
        Ok(())
    }

    /// Stored scan order and four native bytes per pixel, without channel conversion.
    pub fn image(&self) -> &[u8] {
        &self.bytes[..offsets(self.revision).pc as usize]
    }

    pub fn set_image(&mut self, pixels: &[u8]) -> io::Result<()> {
        if pixels.len() != self.image().len() {
            return Err(invalid());
        }
        self.bytes[..pixels.len()].copy_from_slice(pixels);
        Ok(())
    }

    pub fn layer_count(&self) -> usize {
        layers(self.revision).count
    }

    pub fn layer(&self, i: usize) -> io::Result<Layer<'_>> {
        let l = layers(self.revision);
        if i >= l.count {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Layer {
            name: name(&self.bytes, l.names + i * NAME_BYTES)?,
            attribute: self.bytes[l.attributes + i],
            words: l.words.map(|base| {
                let at = base + 2 * i;
                u16::from_le_bytes(self.bytes[at..at + 2].try_into().unwrap())
            }),
        })
    }

    pub fn set_layer(&mut self, i: usize, value: Layer<'_>) -> io::Result<()> {
        let l = layers(self.revision);
        if i >= l.count {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        put_name(&mut self.bytes, l.names + i * NAME_BYTES, value.name)?;
        self.bytes[l.attributes + i] = value.attribute;
        for (base, word) in l.words.into_iter().zip(value.words) {
            let at = base + 2 * i;
            self.bytes[at..at + 2].copy_from_slice(&word.to_le_bytes());
        }
        Ok(())
    }

    pub fn set_history(&mut self, history: &crate::history::History) {
        history.write(self.revision, &mut self.bytes);
    }

    pub fn bgm(&self) -> &[u8] {
        name(
            &self.bytes,
            offsets(self.revision).script as usize - NAME_BYTES,
        )
        .unwrap()
    }

    pub fn loop_effect(&self) -> &[u8] {
        name(
            &self.bytes,
            offsets(self.revision).script as usize + NAME_BYTES,
        )
        .unwrap()
    }

    pub fn window(&self) -> u8 {
        self.bytes[match self.revision {
            Revision::E1 => 0x9056,
            Revision::E2 => 0x1d5753,
        }]
    }

    /// Each stored history plane has 256 rows of 256 bytes.
    pub fn plane(&self, i: usize) -> io::Result<&[u8]> {
        if i >= 3 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let start = layers(self.revision).planes + i * 65536;
        Ok(&self.bytes[start..start + 65536])
    }
}
