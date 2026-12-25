//! The native queue keeps at most 250 entries in three 256-by-256 planes.
use crate::{Revision, save::Slot};
use std::{collections::VecDeque, io};

const MAX: usize = 250;
const STRIDE: usize = 256;
const PLANE: usize = 256 * STRIDE;

// E1 485F30 and E2 455910 append the selected label to the text plane only.
const JP: (&[u8], &[u8]) = (b"\x81\xa6\x81\x40", b"\x81\x40\x81\xa6");
const CN: (&[u8], &[u8]) = (b"\xa1\xf9\xa1\xa1", b"\xa1\xa1\xa1\xf9");

#[derive(Debug, Default, Clone)]
pub struct History(VecDeque<[Box<[u8]>; 3]>);

fn offsets(revision: Revision) -> (usize, usize) {
    match revision {
        Revision::E1 => (0x9044, 0x9a78),
        Revision::E2 => (0x1d574c, 0x1d5759),
    }
}

impl History {
    fn rows(slot: &Slot) -> io::Result<impl ExactSizeIterator<Item = io::Result<[&[u8]; 3]>>> {
        let (count, _) = offsets(slot.revision());
        let count =
            u32::from_le_bytes(slot.as_bytes()[count..count + 4].try_into().unwrap()) as usize;
        if count > MAX {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let planes = [slot.plane(0)?, slot.plane(1)?, slot.plane(2)?];
        Ok((0..count).map(move |i| {
            let mut row = [&[][..]; 3];
            for (dest, plane) in row.iter_mut().zip(planes) {
                let data = &plane[i * STRIDE..(i + 1) * STRIDE];
                let len = data
                    .iter()
                    .position(|&b| b == 255)
                    .ok_or(io::ErrorKind::InvalidData)?;
                *dest = &data[..len];
            }
            Ok(row)
        }))
    }

    pub fn validate(slot: &Slot) -> io::Result<()> {
        Self::rows(slot)?.try_for_each(|row| row.map(|_| ()))
    }

    pub fn from_slot(slot: &Slot) -> io::Result<Self> {
        let rows = Self::rows(slot)?;
        let mut records = VecDeque::with_capacity(rows.len());
        for row in rows {
            records.push_back(row?.map(|field| field.iter().map(|&b| !b).collect()));
        }
        Ok(Self(records))
    }

    pub fn push(&mut self, line: &[u8], speaker: &[u8], voice: &[u8]) -> io::Result<()> {
        let fields = [line, speaker, voice];
        if fields
            .iter()
            .any(|field| field.len() >= STRIDE || field.contains(&0))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.append(fields.map(Box::from));
        Ok(())
    }

    fn append(&mut self, fields: [Box<[u8]>; 3]) {
        if self.0.len() == MAX {
            self.0.pop_front();
        }
        self.0.push_back(fields);
    }

    pub fn push_choice(&mut self, label: &[u8], chinese: bool) -> io::Result<()> {
        let (start, end) = if chinese { CN } else { JP };
        if label.len() >= STRIDE - start.len() - end.len() || label.contains(&0) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let line = [start, label, end].concat().into_boxed_slice();
        self.append([line, Box::default(), Box::default()]);
        Ok(())
    }

    pub fn last_dialogue(&self) -> Option<&[u8]> {
        self.entries().rev().find_map(|[line, speaker, voice]| {
            let choice = speaker.is_empty()
                && voice.is_empty()
                && [JP, CN]
                    .iter()
                    .any(|&(start, end)| line.starts_with(start) && line.ends_with(end));
            (!choice).then_some(line)
        })
    }

    pub fn entries(&self) -> impl DoubleEndedIterator<Item = [&[u8]; 3]> + ExactSizeIterator {
        self.0
            .iter()
            .map(|r| [r[0].as_ref(), r[1].as_ref(), r[2].as_ref()])
    }

    pub(crate) fn write(&self, revision: Revision, bytes: &mut [u8]) {
        let (count, first) = offsets(revision);
        bytes[count..count + 4].copy_from_slice(&(self.0.len() as u32).to_le_bytes());
        for (idx, fields) in self.0.iter().enumerate() {
            for (plane, field) in fields.iter().enumerate() {
                let start = first + plane * PLANE + idx * STRIDE;
                let dest = &mut bytes[start..start + STRIDE];
                for (b, &src) in dest.iter_mut().zip(field.iter()) {
                    *b = !src;
                }
                dest[field.len()] = 255;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn choice_history_keeps_the_previous_dialogue_for_checkpoints() {
        let mut h = History::default();
        h.push(b"line", b"name", b"voice").unwrap();
        h.push_choice(&[b'a'; 247], false).unwrap();
        assert_eq!(h.entries().next_back().unwrap()[0].len(), 255);
        assert!(h.push_choice(&[b'a'; 248], false).is_err());
        assert_eq!(h.entries().len(), 2);
        h.push_choice(b"b", true).unwrap();
        assert_eq!(
            h.entries().next_back().unwrap()[0],
            b"\xa1\xf9\xa1\xa1b\xa1\xa1\xa1\xf9"
        );
        assert_eq!(h.last_dialogue(), Some(b"line".as_slice()));
    }

    #[test]
    fn overflow_keeps_corresponding_names_and_voices() {
        let mut history = History::default();
        for n in 1..=251 {
            history.push(&[n], &[n, 1], &[n, 2]).unwrap();
        }
        assert_eq!(history.entries().len(), MAX);
        assert_eq!(history.entries().next().unwrap()[0], &[2]);
        assert_eq!(history.entries().next_back().unwrap()[2], &[251, 2]);
        assert!(history.push(&[1; 256], &[], &[]).is_err());
        assert_eq!(history.entries().next().unwrap()[1], &[2, 1]);
    }
}
