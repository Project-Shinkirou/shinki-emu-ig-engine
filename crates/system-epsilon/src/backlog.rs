//! E2 JP 407937 (rectangles), 409142 (initial index), 4093D0 (input),
//! 40ACF0 (text), 40B220 (scrollbar). No E1 coordinate assumptions.
use crate::history::History;

pub const PAGE: usize = 4;
pub const PITCH: i32 = 146;
const TRAVEL: i32 = 478;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Row(usize),
    Up,
    Down,
    Track,
    Exit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct View {
    first: usize,
    count: usize,
    hover: Option<Target>,
}

impl View {
    pub fn new(history: &History) -> Result<Self, &'static str> {
        for [_, _, voice] in history.entries() {
            let stem = voice.strip_suffix(b".ogg").unwrap_or(voice);
            if (!voice.is_empty() && stem.is_empty())
                || !stem
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return Err("invalid backlog voice stem");
            }
        }
        let count = history.entries().len();
        Ok(Self {
            first: count.saturating_sub(PAGE),
            count,
            hover: None,
        })
    }

    pub fn first(self) -> usize {
        self.first
    }
    pub fn hover(self) -> Option<Target> {
        self.hover
    }
    pub fn thumb(self) -> Option<i32> {
        let last = self.count.saturating_sub(PAGE);
        (last != 0).then(|| 62 + self.first as i32 * TRAVEL / last as i32)
    }
    pub fn scroll(&mut self, delta: isize) {
        self.first = self
            .first
            .saturating_add_signed(delta)
            .min(self.count.saturating_sub(PAGE));
    }
    pub fn drag(&mut self, top: i32) {
        self.first = (top - 62).clamp(0, TRAVEL) as usize * self.count.saturating_sub(PAGE)
            / TRAVEL as usize;
    }
    pub fn navigate(&mut self, down: bool) {
        let Some(Target::Row(i)) = self.hover else {
            self.hover = (self.count != 0).then_some(Target::Row(0));
            return;
        };
        let visible = (self.count - self.first).min(PAGE);
        if down && i + 1 == visible && self.first + visible < self.count {
            self.scroll(1);
        } else if !down && i == 0 && self.first != 0 {
            self.scroll(-1);
        } else {
            self.hover = Some(Target::Row(if down {
                (i + 1) % visible
            } else {
                (i + visible - 1) % visible
            }));
        }
    }
    pub fn point(&mut self, x: f32, y: f32) {
        self.hover = match (x.floor() as i32, y.floor() as i32) {
            (4..740, 8..586) => {
                let offset = y as usize - 8;
                let i = offset / PITCH as usize;
                (offset % (PITCH as usize) < 140 && self.first + i < self.count)
                    .then_some(Target::Row(i))
            }
            (765..787, 44..64) => Some(Target::Up),
            (765..787, 569..588) => Some(Target::Down),
            (765..785, 66..=567) => Some(Target::Track),
            (742..794, 15..34) => Some(Target::Exit),
            _ => None,
        };
    }
}

// 445D30: allow one trailing punctuation/small kana cell beyond column 23.
fn hanging(pair: &[u8]) -> bool {
    matches!(
        u16::from_be_bytes([pair[0], pair[1]]),
        0x8141
            | 0x8142
            | 0x8148
            | 0x8149
            | 0x816a
            | 0x8176
            | 0x8178
            | 0x8199
            | 0x81f4
            | 0x829f
            | 0x82a1
            | 0x82a3
            | 0x82a5
            | 0x82a7
            | 0x82e1
            | 0x82e3
            | 0x82e5
            | 0x82c1
            | 0x8340
            | 0x8342
            | 0x8344
            | 0x8346
            | 0x8348
            | 0x8383
            | 0x8385
            | 0x8387
            | 0x8362
    )
}

/// A run borrows the original encoded bytes; ruby uses a separate small face.
pub struct Run<'a> {
    pub bytes: &'a [u8],
    pub x: i32,
    pub y: i32,
    pub size: u8,
    pub color: [u8; 4],
}

pub fn layout<'a>(
    row: usize,
    [line, name, _]: [&'a [u8]; 3],
    out: &mut Vec<Run<'a>>,
) -> Result<(), &'static str> {
    let y = row as i32 * PITCH;
    if !name.is_empty() {
        out.push(Run {
            bytes: name,
            x: 54 - (name.len() as i32 / 2 - 1) * 10,
            y: y + 10,
            size: 20,
            color: [255, 255, 0, 255],
        });
    }
    if line.starts_with(&[0x81, 0xa6]) {
        out.push(Run {
            bytes: line,
            x: 378 - (line.len() as i32 / 2 - 1) * 13,
            y: y + 66,
            size: 26,
            color: [240, 0, 255, 255],
        });
        return Ok(());
    }
    body(line, 118, y + 34, 36, None, |run| out.push(run)).map(|_| ())
}

/// 47D3E0: the text surface starts at screen Y=480.
pub fn e1_dialogue<'a>(line: &'a [u8], out: &mut Vec<Run<'a>>) -> Result<(), &'static str> {
    body(line, 52, 496, 35, Some(24), |run| out.push(run)).map(|_| ())
}

#[test]
fn e1_line_origin_and_wrap_are_independent_of_speaker() {
    let mut line = [0x82, 0xa0].repeat(23);
    line.extend([0x82, 0xa2, 0x81, 0x90, 0x82, 0xa4]);
    let mut runs = vec![];
    e1_dialogue(&line, &mut runs).unwrap();
    assert_eq!(
        runs.iter().map(|r| (r.x, r.y, r.size)).collect::<Vec<_>>(),
        [(52, 496, 24), (52, 531, 24), (52, 566, 24)]
    );
}

pub fn dialogue<'a>(line: &'a [u8], out: &mut Vec<Run<'a>>) -> Result<(), &'static str> {
    // 44DBED initializes the text cursor independently of the speaker.
    body(line, 62, 480, 39, Some(26), |run| out.push(run)).map(|_| ())
}

/// Native save cursor after the last horizontal glyph, independent of host translation.
pub fn e1_dialogue_cursor(line: &[u8]) -> Result<(i16, i16, u8), &'static str> {
    // 47D3E0 stores Y relative to the message surface at screen Y=480.
    body(line, 52, 16, 35, Some(24), |_| {}).map(|(cursor, _)| cursor)
}

pub fn dialogue_cursor(line: &[u8]) -> Result<(i16, i16, u8), &'static str> {
    body(line, 62, 480, 39, Some(26), |_| {}).map(|(cursor, _)| cursor)
}

// +11429 counts encoded bytes, not the inline size and ruby commands.
pub(crate) fn e1_line_bytes(line: &[u8], vertical: bool) -> Result<u8, &'static str> {
    if vertical {
        return columns(line, &[], 680, |_| {}, crate::Revision::E1).map(|(_, n)| n);
    }
    body(line, 52, 16, 35, Some(24), |_| {}).map(|(_, bytes)| bytes)
}

/// 44F420: names occupy a separate column. The wait marker uses the
/// post-line X coordinate and the last glyph's vertical advance.
pub fn vertical<'a>(
    line: &'a [u8],
    speaker: &'a [u8],
    x: i32,
    out: &mut Vec<Run<'a>>,
) -> Result<(i32, i32), &'static str> {
    columns(line, speaker, x, |run| out.push(run), crate::Revision::E2)
        .map(|(position, _)| position)
}

pub fn e1_vertical<'a>(
    line: &'a [u8],
    x: i32,
    out: &mut Vec<Run<'a>>,
) -> Result<(i32, i32), &'static str> {
    columns(line, &[], x, |run| out.push(run), crate::Revision::E1).map(|(position, _)| position)
}

fn columns<'a>(
    line: &'a [u8],
    speaker: &'a [u8],
    mut x: i32,
    mut emit: impl FnMut(Run<'a>),
    revision: crate::Revision,
) -> Result<((i32, i32), u8), &'static str> {
    let mut column_bytes = 0;
    let (top, size, limit) = match revision {
        crate::Revision::E1 => (12, 22, 23),
        crate::Revision::E2 => (52, 26, 16),
    };
    let mut y = top;
    for (bytes, body) in [(speaker, false), (line, true)] {
        if !body && bytes.is_empty() {
            continue;
        }
        y = top;
        column_bytes = 0;
        let mut pos = 0;
        let mut count = 0;
        let mut ruby = None;
        while pos < bytes.len() {
            if revision == crate::Revision::E1 && bytes[pos] == b'<' {
                pos += 1;
                if let Some((right, start)) = ruby.take() {
                    let len = bytes[pos..]
                        .iter()
                        .position(|&b| b == b'>')
                        .ok_or("unterminated E1 vertical ruby")?;
                    if len % 2 != 0 || len >= 128 {
                        return Err("invalid E1 vertical ruby length");
                    }
                    // 478830 skips a reading if its base wrapped above the start.
                    if y >= start {
                        let first = start + (y - start) / 2 - (len / 2) as i32 * 6;
                        for (i, pair) in bytes[pos..pos + len].as_chunks::<2>().0.iter().enumerate() {
                            emit(Run {
                                bytes: pair,
                                x: right,
                                y: first + 12 * i as i32,
                                size: 12,
                                color: [255; 4],
                            });
                        }
                    }
                    pos += len + 1;
                } else {
                    ruby = Some((x + 24, y + 22));
                }
                continue;
            }
            let width = if bytes[pos].is_ascii() { 1 } else { 2 };
            let glyph = bytes
                .get(pos..pos + width)
                .ok_or("truncated vertical glyph")?;
            pos += width;
            if revision == crate::Revision::E1 && glyph == [0x81, 0xab] {
                return Ok(((x, y), column_bytes as u8));
            }
            if body && glyph == [0x81, 0x90] {
                x -= 42;
                y = top;
                count = 0;
                column_bytes = 0;
                continue;
            }
            column_bytes += width;
            emit(Run {
                bytes: glyph,
                x,
                y,
                size,
                color: [255; 4],
            });
            y += i32::from(size);
            count += 1;
            if revision == crate::Revision::E1 && bytes[pos..].starts_with(&[0x81, 0xe8]) {
                let code = bytes.get(pos..pos + 4).ok_or("short E1 vertical gaiji")?;
                gaiji(code).ok_or("invalid E1 vertical gaiji")?;
                emit(Run {
                    bytes: code,
                    x: x - 2,
                    y: y + 22,
                    size: 24,
                    color: [255; 4],
                });
                pos += 4;
                column_bytes += 4;
                count += 2;
                y += 24;
            }
            if body && count >= limit {
                if bytes[pos..].starts_with(&[0x81, 0x90]) {
                    pos += 2;
                } else if let Some(next) = bytes.get(pos..pos + 2)
                    && hanging(next)
                {
                    emit(Run {
                        bytes: next,
                        x,
                        y,
                        size,
                        color: [255; 4],
                    });
                    pos += 2;
                }
                x -= 42;
                y = top;
                count = 0;
                column_bytes = 0;
            }
        }
        if ruby.is_some() {
            return Err("unpaired E1 vertical ruby");
        }
        x -= 42;
    }
    Ok(((x, y), column_bytes as u8))
}

#[test]
fn vertical_name_wrap_hanging_and_explicit_break() {
    let mut bytes = [0x82, 0xa0].repeat(16);
    bytes.extend([0x81, 0x42, 0x82, 0xa2, 0x81, 0x90, 0x82, 0xa4]);
    let mut runs = Vec::new();
    let cursor = vertical(&bytes, &[0x82, 0xa6], 712, &mut runs).unwrap();
    assert_eq!((runs[0].x, runs[0].y), (712, 52));
    assert_eq!((runs[17].x, runs[17].y), (670, 468));
    assert_eq!((runs[18].x, runs[18].y), (628, 52));
    assert_eq!(cursor, (544, 78));
    let mut exact = [0x82, 0xa0].repeat(16);
    exact.extend([0x81, 0x90, 0x82, 0xa2]);
    assert_eq!(
        vertical(&exact, &[], 712, &mut Vec::new()).unwrap(),
        (628, 78)
    );
    assert!(vertical(&[0x82], &[], 712, &mut Vec::new()).is_err());
}

fn body<'a>(
    line: &'a [u8],
    left: i32,
    mut y: i32,
    pitch: i32,
    dialogue_size: Option<u8>,
    mut emit: impl FnMut(Run<'a>),
) -> Result<((i16, i16, u8), u8), &'static str> {
    let mut line_bytes = 0;
    let mut breaks = 0;
    let mut col = 0;
    let mut size = dialogue_size.unwrap_or(26);
    let mut advance = 0;
    let mut pos = 0;
    let mut ruby: Option<i32> = None;
    while pos < line.len() {
        match line[pos] {
            b'<' if ruby.is_some()
                || !matches!(
                    line[pos + 1..].iter().find(|&&b| matches!(b, b'<' | b'>')),
                    Some(b'>')
                ) =>
            {
                pos += 1;
                if let Some(start) = ruby.take() {
                    let len = line[pos..]
                        .iter()
                        .position(|&b| b == b'>')
                        .ok_or("unterminated backlog ruby")?;
                    emit(Run {
                        bytes: &line[pos..pos + len],
                        x: left + (start + advance) / 2 - len as i32 * 3,
                        y: y - if dialogue_size == Some(24) { 10 } else { 12 },
                        size: 12,
                        color: [255; 4],
                    });
                    pos += len + 1;
                } else {
                    ruby = Some(advance);
                }
            }
            b'#' => {
                // History skips controls; 445EC0 and 477350 change the live font.
                let change_size = dialogue_size.is_some() && line.get(pos + 1) == Some(&b's');
                match line.get(pos + 1) {
                    Some(b's' | b'f' | b'b' | b'v' | b'p') => {}
                    _ => return Err("unsupported backlog control"),
                };
                pos += 2;
                let end = pos
                    + line[pos..]
                        .iter()
                        .position(|&b| b == b'#')
                        .ok_or("unterminated backlog control")?;
                if change_size {
                    size = std::str::from_utf8(&line[pos..end])
                        .ok()
                        .and_then(|n| n.parse::<u8>().ok())
                        .filter(|&n| n != 0)
                        .ok_or("invalid dialogue font size")?;
                }
                pos = end + 1;
            }
            _ => {
                let start = pos;
                let x = left + advance;
                while pos < line.len() && line[pos] != b'#' && (pos == start || line[pos] != b'<') {
                    let width = if line[pos].is_ascii() { 1 } else { 2 };
                    let pair = line
                        .get(pos..pos + width)
                        .ok_or("truncated backlog glyph")?;
                    if dialogue_size == Some(24) && pair == [0x81, 0xe8] {
                        break;
                    }
                    if pair == [0x81, 0x90]
                        || (col >= 23 && (col > 23 || width == 1 || !hanging(pair)))
                    {
                        break;
                    }
                    col += 1;
                    line_bytes += width;
                    advance += i32::from(size);
                    pos += width;
                }
                if pos > start {
                    emit(Run {
                        bytes: &line[start..pos],
                        x,
                        y,
                        size,
                        color: [255; 4],
                    });
                }
                if dialogue_size == Some(24) && line[pos..].starts_with(&[0x81, 0xe8]) {
                    let code = line.get(pos..pos + 4).ok_or("short E1 gaiji")?;
                    gaiji(code).ok_or("invalid E1 gaiji")?;
                    emit(Run {
                        bytes: code,
                        x: left + advance + 2,
                        y,
                        size: 24,
                        color: [255; 4],
                    });
                    advance += 26;
                    line_bytes += 4;
                    col += 2;
                    pos += 4;
                }
                let newline = line[pos..].starts_with(&[0x81, 0x90]);
                if newline || col >= 23 {
                    if newline {
                        pos += 2;
                    }
                    col = 0;
                    line_bytes = 0;
                    advance = 0;
                    y += pitch;
                    breaks += 1;
                }
            }
        }
    }
    if ruby.is_some() {
        return Err("unpaired backlog ruby");
    }
    Ok((
        ((left + advance) as i16, y as i16, breaks),
        line_bytes as u8,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_short_histories_have_no_scroll_range() {
        let mut history = History::default();
        for _ in 0..=PAGE {
            let mut view = View::new(&history).unwrap();
            view.scroll(4);
            view.point(4., 8.);
            assert_eq!(view.hover().is_some(), history.entries().len() != 0);
            assert_eq!((view.first(), view.thumb()), (0, None));
            history.push(b"a", b"", b"").unwrap();
        }
        let mut view = View::new(&history).unwrap();
        assert_eq!((view.first(), view.thumb()), (1, Some(540)));
        view.drag(62);
        assert_eq!(view.first(), 0);
        view.point(4., 148.);
        assert_eq!(view.hover(), None);
        view.point(4., 154.);
        assert_eq!(view.hover(), Some(Target::Row(1)));
    }

    #[test]
    fn corrupt_voice_is_not_an_archive_path() {
        let mut history = History::default();
        history.push(b"a", b"", b"../x").unwrap();
        assert!(View::new(&history).is_err());
    }

    #[test]
    fn inline_commands_and_ruby_do_not_count_as_body_cells() {
        let mut runs = Vec::new();
        layout(0, [b"#s2#<AB<cd>E", b"", b""], &mut runs).unwrap();
        assert_eq!(runs[0].bytes, b"AB");
        assert_eq!((runs[1].size, runs[1].y), (12, 22));
        assert_eq!(runs[2].x, 170);
        assert!(layout(0, [b"#s", b"", b""], &mut runs).is_err());
    }

    #[test]
    fn hanging_punctuation_and_explicit_break_share_one_wrap() {
        let mut line = [0x82, 0xa0].repeat(23);
        line.extend([0x81, 0x42, 0x81, 0x90, 0x82, 0xa0]);
        let mut runs = Vec::new();
        layout(0, [&line, b"", b""], &mut runs).unwrap();
        assert_eq!(runs[0].bytes.len(), 48);
        assert_eq!(runs[1].y, 70);
    }
}

#[test]
fn dialogue_preserves_literal_brackets_and_native_line_spacing() {
    let mut runs = Vec::new();
    dialogue(b"<A>\x81\x90#s20#<B<r>", &mut runs).unwrap();
    assert_eq!(runs[0].bytes, b"<A>");
    assert_eq!(
        (runs[1].x, runs[1].y, runs[1].bytes),
        (62, 519, b"B".as_slice())
    );
    assert_eq!((runs[2].size, runs[2].y), (12, 507));
}

#[test]
fn e1_vertical_wrap_and_wait_marker() {
    let mut bytes = [0x82, 0xa0].repeat(23);
    bytes.extend([0x82, 0xa2, 0x81, 0xab]);
    let mut runs = Vec::new();
    assert_eq!(e1_vertical(&bytes, 680, &mut runs).unwrap(), (638, 34));
    assert_eq!(runs.len(), 24);
    assert_eq!((runs[22].x, runs[22].y, runs[22].size), (680, 496, 22));
    assert_eq!((runs[23].x, runs[23].y), (638, 12));
}

#[test]
fn inline_size_changes_advance_without_affecting_backlog() {
    let mut runs = Vec::new();
    dialogue(b"#s50#\x82\xa0\x82\xa2#s26#\x82\xa4", &mut runs).unwrap();
    assert_eq!((runs[0].size, runs[1].size, runs[1].x), (50, 26, 162));
    runs.clear();
    e1_dialogue(b"#s54#\x82\xa0#s24#\x82\xa2", &mut runs).unwrap();
    assert_eq!((runs[0].size, runs[1].size, runs[1].x), (54, 24, 106));
    runs.clear();
    layout(0, [b"#s50#\x82\xa0", b"", b""], &mut runs).unwrap();
    assert_eq!(runs[0].size, 26);
    for invalid in [b"#s0#".as_slice(), b"#s256#", b"#s#", b"#s54"] {
        assert!(dialogue(invalid, &mut runs).is_err());
    }
}

#[test]
fn e2_timed_cursor_wraps_at_the_last_glyph() {
    let mut line = [0x82, 0xa0].repeat(23);
    assert_eq!(dialogue_cursor(&line), Ok((62, 519, 1)));
    line.extend([0x82, 0xa2]);
    assert_eq!(dialogue_cursor(&line), Ok((88, 519, 1)));
    assert_eq!(
        dialogue_cursor(b"#s50#\x82\xa0#s26#\x82\xa2"),
        Ok((138, 480, 0))
    );
}

#[test]
fn e1_saved_column_ignores_ruby_and_resets_after_break() {
    assert_eq!(e1_line_bytes(b"#s48#<AB<cd>E", false), Ok(3));
    for vertical in [true, false] {
        let mut line = [0x82, 0xa0].repeat(23);
        assert_eq!(e1_line_bytes(&line, vertical), Ok(0));
        line.extend([0x82, 0xa2, 0x81, 0x90, 0x82, 0xa4]);
        assert_eq!(e1_line_bytes(&line, vertical), Ok(2));
    }
}

/// 47D3E0 / 47F700: E1 external glyphs use two decimal atlas digits.
pub fn gaiji(bytes: &[u8]) -> Option<u8> {
    match bytes {
        [0x81, 0xe8, a @ b'0'..=b'9', b @ b'0'..=b'9'] => Some((a - b'0') * 10 + (b - b'0')),
        _ => None,
    }
}

#[test]
fn e1_gaiji_is_one_atlas_cell_with_four_encoded_bytes() {
    let line = b"\x82\xa0\x81\xe835\x82\xa2";
    let mut runs = Vec::new();
    e1_dialogue(line, &mut runs).unwrap();
    assert_eq!(
        (gaiji(runs[1].bytes), runs[1].x, runs[2].x),
        (Some(35), 78, 102)
    );
    assert_eq!(e1_line_bytes(line, false), Ok(8));
    runs.clear();
    e1_vertical(line, 680, &mut runs).unwrap();
    assert_eq!((runs[1].x, runs[1].y, runs[2].y), (678, 56, 58));
    assert!(e1_dialogue(b"\x82\xa0\x81\xe83", &mut runs).is_err());
    assert!(e1_vertical(b"\x82\xa0\x81\xe83a", 680, &mut runs).is_err());
}

#[test]
fn e1_ruby_uses_the_side_of_the_base_without_advancing_it() {
    let line = b"<\x82\xa0\x82\xa2<\x82\xa4\x82\xa6>\x82\xa8";
    let mut runs = Vec::new();
    let pen = e1_vertical(line, 680, &mut runs).unwrap();
    assert_eq!(pen, (638, 78));
    assert_eq!((runs[2].x, runs[2].y, runs[2].size), (704, 33, 12));
    assert_eq!((runs[3].x, runs[3].y), (704, 45));
    assert_eq!((runs[4].x, runs[4].y), (680, 56));
    assert_eq!(e1_line_bytes(line, true), Ok(6));
    runs.clear();
    e1_dialogue(line, &mut runs).unwrap();
    assert_eq!((runs[1].x, runs[1].y, runs[1].size), (64, 486, 12));
    for bad in [
        b"<\x82\xa0".as_slice(),
        b"<\x82\xa0<\x82>",
        b"<\x82\xa0<\x82\xa2",
    ] {
        assert!(e1_vertical(bad, 680, &mut runs).is_err());
    }
}
