//! Script.dll stages names and coordinates separately before opcode 14.
#[derive(Clone, Copy, Debug)]
pub struct Command<'a>(&'a [u8]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GalleryImage {
    Background,
    Preload,
    Foreground(u8),
}

// State 25 (10022310) interpolates signed source origins from 1001D070.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Overlay {
    from: [i16; 2],
    to: [i16; 2],
    pub duration: u32,
}
impl Overlay {
    pub fn decode(r: &[u8]) -> Option<Self> {
        let word = |i: usize| i16::from_le_bytes([r[i], r[i + 1]]);
        if r.len() != 28 || r[..2] != [0x81, 28] {
            return None;
        }
        let duration = u32::from_le_bytes(r[24..].try_into().ok()?);
        (duration != 0).then(|| Self {
            from: [word(8), word(10)],
            to: [word(16), word(18)],
            duration,
        })
    }
    pub fn sample(self, elapsed: u32) -> (i32, i32, u8) {
        let elapsed = i64::from(elapsed.min(self.duration));
        let duration = i64::from(self.duration);
        let coord = |i: usize| {
            (i64::from(self.from[i])
                + i64::from(self.to[i].wrapping_sub(self.from[i])) * elapsed / duration)
                as i16 as i32
        };
        (coord(0), coord(1), (255 * elapsed / duration) as u8)
    }
}

impl<'a> Command<'a> {
    pub fn gallery(self) -> Option<GalleryImage> {
        match self.0[0] {
            0x0f => Some(GalleryImage::Background),
            0xae => Some(GalleryImage::Preload),
            0x9c => Some(GalleryImage::Foreground(self.0[2])),
            _ => None,
        }
    }

    pub fn decode(record: &'a [u8]) -> Option<Self> {
        match record {
            [0x0f | 0x10 | 0xae | 0xb4, 4, _, len, data @ ..]
            | [0x12 | 0x9c, 4, 0..=9, len, data @ ..]
                if data.len() == usize::from(*len) => {}
            [0xb7, 4, _, _] => {}
            [0x11, 8, _, _, _, _, _, _]
            | [0x13, 8, 0..=9, 0..=127, _, _, _, _]
            | [0x16, 8, _, _, _, _, _, _] => {}
            _ => return None,
        }
        Some(Self(record))
    }
}

#[derive(Default, Clone, Debug)]
pub struct Layer {
    pub name: Vec<u8>,
    pub center_x: i16,
    pub top: i16,
    pub scale: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Mode(bool),
    Clear,
    Fade { show: bool, ms: u32 },
}

impl Window {
    pub fn alpha(self, maximum: u8, remaining_ms: u32) -> u8 {
        match self {
            Self::Fade { show, ms } => {
                let amount = (u64::from(maximum) * u64::from(ms - remaining_ms.min(ms))
                    / u64::from(ms)) as u8;
                if show { amount } else { maximum - amount }
            }
            _ => maximum,
        }
    }
}

// Script.dll 1001FCA0 draws these slots after the ten actor layers.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Icon {
    pub kind: u8,
    pub destination: [i16; 4],
    pub source: [i16; 4],
    pub interval: u32,
    pub alpha: u32,
    pub cycles: u32,
    pub active: bool,
}

#[derive(Default, Clone, Copy, Debug)]
struct IconClock {
    elapsed: u64,
    frame: u8,
    origin: [i16; 2],
    // Runtime-only rectangle at +9316..+9376. Not in the save planes.
    extra: [i16; 4],
    done: bool,
}

impl Icon {
    pub fn decode(r: &[u8]) -> Option<Self> {
        if r.len() != 20 || r[..2] != [0xb1, 20] || r[2] >= 10 {
            return None;
        }
        let value = |i: usize| u32::from_le_bytes(r[i..i + 4].try_into().unwrap());
        let kind = r[3];
        let source = match kind {
            0 => [0, 0, 80, 59],
            1 => [700, 0, 82, 59],
            2 => [91, 42, 30, 52],
            3 | 4 => [135, 203, 26, 76],
            5 => [174, 0, 62, 64],
            6 => [174, 140, 62, 64],
            7 => [320, 0, 58, 72],
            8 => [320, 178, 58, 72],
            9 => [584, 0, 84, 78],
            10 => [808, 0, 84, 78],
            11 => [772, 442, 66, 54],
            12 => [580, 442, 66, 54],
            13 => [515, 464, 42, 48],
            14 => [390, 398, 42, 48],
            15 => [334, 278, 18, 32],
            16 | 17 | 33 => [0; 4],
            18 => [362, 246, 58, 102],
            19 => [254, 0, 54, 106],
            20 => [340, 602, 40, 42],
            21 => [340, 646, 40, 42],
            22 => [340, 532, 66, 64],
            23 => [274, 532, 66, 64],
            24 => [394, 12, 16, 32],
            25 => [394, 130, 16, 32],
            26 => [92, 300, 26, 46],
            27 => [92, 254, 26, 46],
            28 | 29 => [88, 44, 36, 46],
            30 => [0, 510, 216, 136],
            31 => [8, 190, 74, 82],
            32 => [540, 610, 74, 82],
            34 | 35 => [172, 291, 78, 64],
            _ => return None,
        };
        let interval = value(16);
        if interval == 0 && matches!(kind, 2..=8|11..=18|20..=25|28|29|31..=35) {
            return None;
        }
        let destination = [
            i16::from_le_bytes([r[4], r[5]]),
            i16::from_le_bytes([r[6], r[7]]),
            if matches!(kind, 3..=8 | 13 | 14) {
                0
            } else {
                source[2]
            },
            match kind {
                3..=8 | 13 | 14 | 18 => 0,
                24 | 25 => 36,
                _ => source[3],
            },
        ];
        let alpha = match kind {
            2..=8 | 11 | 12 | 15..=17 | 20..=29 | 31..=35 => 0,
            13 | 14 | 18 | 19 => 255,
            _ => value(12),
        };
        Some(Self {
            kind,
            source,
            destination,
            interval,
            alpha,
            cycles: value(8),
            active: true,
        })
    }

    fn center(&mut self, origin: [i16; 2], width: i16, height: i16) {
        self.destination = [
            origin[0].wrapping_sub(width / 2),
            origin[1].wrapping_sub(height / 2),
            width,
            height,
        ];
    }

    fn bubble(&mut self, clock: &mut IconClock, ms: u64, duration: u64) {
        let [x, y] = clock.origin;
        let scale = |v: i16| (u64::from(v as u16) * ms.min(duration) / duration) as i16;
        if clock.frame == 0 {
            let (w, h) = (scale(146), scale(122));
            let right = matches!(self.kind, 4 | 6 | 8 | 32 | 35);
            clock.extra = [
                if right { x.wrapping_add(146 - w) } else { x },
                y.wrapping_add(122 - h),
                w,
                h,
            ];
            if ms > duration {
                clock.frame = 1;
                clock.elapsed = 0;
                let offset = match self.kind {
                    31 => [50, 12],
                    32 => [26, 14],
                    34 => [48, 28],
                    35 => [36, 26],
                    _ => return,
                };
                self.destination[0] = x.wrapping_add(offset[0]);
                self.destination[1] = y.wrapping_add(offset[1]);
                self.alpha = 255;
            }
        } else if self.kind <= 8 {
            let (ox, oy) = [(82, 97), (68, 97), (80, 62), (66, 62), (80, 59), (66, 59)]
                [usize::from(self.kind - 3)];
            let (w, h) = (scale(self.source[2]), scale(self.source[3]));
            self.center([x.wrapping_add(ox), y.wrapping_add(oy)], w, h);
            if self.kind <= 4 {
                self.destination[1] = y.wrapping_add(oy - h);
            }
            self.alpha = (255 * ms.min(duration) / duration) as u32;
            clock.done = ms >= duration;
        } else if ms > duration {
            let (base, stride, limit) = match self.kind {
                31 => (190, 83, 2),
                32 => (610, 82, 2),
                _ => (291, 64, 3),
            };
            clock.elapsed = 0;
            clock.frame += 1;
            if clock.frame > limit {
                if self.cycles != 0 {
                    clock.frame = 1;
                } else {
                    clock.done = true;
                }
            }
            self.source[1] = base + stride * i16::from((clock.frame - 1).min(2));
        }
    }

    // 10025230 tests elapsed > interval and restarts at the sampling tick.
    fn tick(&mut self, clock: &mut IconClock, ns: u64) -> bool {
        if clock.done || !self.active {
            return false;
        }
        clock.elapsed = clock.elapsed.saturating_add(ns);
        let ms = clock.elapsed / 1_000_000;
        let duration = u64::from(self.interval);
        let t = ms.min(duration);
        let sine = |degrees: u64| (degrees as f64).to_radians().sin();
        let previous = (self.destination, self.source, self.alpha, clock.extra);
        match self.kind {
            3..=8 | 31 | 32 | 34 | 35 if duration != 0 => self.bubble(clock, ms, duration),
            16 | 17 | 33 if duration != 0 => {
                let (w, h) = if self.kind == 33 { (38, 38) } else { (58, 44) };
                let factor = if clock.frame == 0 {
                    if ms > duration {
                        clock.elapsed = 0;
                        clock.frame = 1;
                        clock.done = self.cycles == 0;
                    }
                    t as f64 / duration as f64
                } else {
                    let span = if self.kind == 17 { 90 } else { 180 };
                    let cos = ((span * t / duration) as f64).to_radians().cos().abs();
                    if ms >= duration {
                        clock.elapsed = 0;
                    }
                    if self.kind == 33 {
                        cos
                    } else {
                        (1. + cos) * 0.5
                    }
                };
                let (w, h) = (
                    (f64::from(w) * factor) as i16,
                    (f64::from(h) * factor) as i16,
                );
                clock.extra = [
                    clock.origin[0].wrapping_sub(w / 2),
                    clock.origin[1].wrapping_sub(h / 2),
                    w,
                    h,
                ];
            }
            0 | 1 | 9 | 10 | 19 | 30 => {
                if ms <= duration {
                    return false;
                }
                clock.elapsed = 0;
                clock.frame += 1;
                let mut frame = clock.frame;
                let (y, stride) = match self.kind {
                    0 | 1 => (0, 59),
                    9 | 10 => (0, 78),
                    19 => (0, 111),
                    _ => (510, 136),
                };
                if self.cycles == 0 {
                    clock.done = frame == 2;
                } else if frame >= if self.kind <= 1 { 3 } else { 2 } {
                    clock.frame = 0;
                    if !matches!(self.kind, 9 | 10) {
                        frame = 0;
                    }
                }
                self.source[1] = y + stride * i16::from(frame);
            }
            2 if duration != 0 => {
                let scale = |n: u64| {
                    if clock.frame == 0 {
                        n * t / duration
                    } else {
                        n - n * t / duration
                    }
                };
                self.center(clock.origin, scale(30) as i16, scale(52) as i16);
                self.alpha = scale(255) as u32;
                if ms >= duration {
                    clock.done = clock.frame == 1;
                    clock.frame = 1;
                    clock.elapsed = 0;
                }
            }
            13 | 14 | 28 | 29 if duration != 0 => {
                let repeating = self.cycles != 0;
                let size = if !repeating && self.kind < 15 {
                    t as f64 / duration as f64
                } else {
                    let angle = if !repeating && self.kind == 28 {
                        90
                    } else {
                        180
                    };
                    sine(angle * t / duration)
                };
                self.center(
                    clock.origin,
                    (f64::from(self.source[2]) * size) as i16,
                    (f64::from(self.source[3]) * size) as i16,
                );
                if self.kind >= 28 {
                    self.alpha = (size * 255.) as u32;
                }
                if ms > duration {
                    clock.done = !repeating;
                    clock.elapsed = 0;
                }
            }
            15 if duration != 0 => {
                let factor = sine(90 * t / duration);
                self.destination[1] = (f64::from(clock.origin[1]) + 24. * factor) as i16;
                self.alpha = (255. * factor) as u32;
                clock.done = ms > duration;
            }
            20..=25 if duration != 0 => {
                let angle = 360 * t / duration;
                let sign = if self.kind.is_multiple_of(2) { 1. } else { -1. };
                let (dx, dy) = match self.kind {
                    20 | 21 => (sign * 30. * sine(angle / 4), 30. * sine(angle / 3)),
                    22 | 23 => (
                        8. * sine(angle) + sign * (angle / 10) as f64,
                        30. * sine(angle / 4),
                    ),
                    _ => (sign * 16. * sine(angle / 4), 8. * sine(angle / 4)),
                };
                self.destination[0] = (f64::from(clock.origin[0]) + dx) as i16;
                self.destination[1] = (f64::from(clock.origin[1]) - dy) as i16;
                self.alpha = (255. * sine(angle / 2)) as u32;
                if ms > duration {
                    clock.done = self.cycles == 0;
                    clock.elapsed = 0;
                }
            }
            26 | 27 => {
                if ms <= duration {
                    return false;
                }
                clock.elapsed = 0;
                clock.frame += 1;
                self.alpha = if clock.frame % 2 == 1 { 255 } else { 0 };
                clock.done = clock.frame == 5;
            }
            11 | 12 | 18 if duration != 0 => {
                clock.done = ms > duration;
                if self.kind == 18 {
                    self.destination[3] = (102 * t / duration) as i16;
                } else {
                    let dx = (48 * t / duration) as i16;
                    self.destination[0] =
                        clock.origin[0].wrapping_add(if self.kind == 11 { dx } else { -dx });
                    self.destination[1] = clock.origin[1].wrapping_add((24 * t / duration) as i16);
                    self.alpha = (((180 * t / duration) as f64).to_radians().sin() * 255.) as u32;
                }
            }
            _ => return false,
        }
        previous != (self.destination, self.source, self.alpha, clock.extra)
    }
}

#[derive(Default, Clone, Debug)]
pub struct Stage {
    pub vertical: bool,
    pub page_rows: u32,
    // Script.dll 1001ADC6 sets +812h; save/load also preserves +813h.
    pub script_flags: [u8; 2],
    pub icons: [Icon; 10],
    clocks: [IconClock; 10],
    pub background: Vec<u8>,
    pub portrait: Vec<u8>,
    pub fill: Option<u32>,
    pub mode: u8,
    pub actors: [Layer; 10],
}

impl Stage {
    pub fn set_icon(&mut self, index: usize, icon: Icon) {
        self.icons[index] = icon;
        self.clocks[index] = IconClock {
            origin: [icon.destination[0], icon.destination[1]],
            ..Default::default()
        };
    }

    pub fn sync_icons(&mut self, stage: &Self) {
        self.icons = stage.icons;
        self.clocks = stage.clocks;
    }

    pub fn icon_parts(&self) -> impl Iterator<Item = (Icon, bool)> + '_ {
        self.icons
            .iter()
            .zip(&self.clocks)
            .filter(|(icon, _)| icon.active)
            .flat_map(|(&icon, clock)| {
                let mut parts = [None; 3];
                let extra = match icon.kind {
                    3 | 5 | 7 | 31 | 34 => Some(([424, 248, 146, 122], 0)),
                    4 | 6 | 8 | 32 | 35 => Some(([424, 120, 146, 122], 0)),
                    16 | 17 => Some(([428, 0, 58, 44], 58)),
                    33 => Some(([20, 390, 38, 38], 46)),
                    _ => None,
                };
                if let Some((source, spacing)) = extra {
                    let mut layer = Icon {
                        source,
                        destination: clock.extra,
                        alpha: 255,
                        ..icon
                    };
                    parts[0] = Some((layer, false));
                    if spacing != 0 {
                        layer.destination[0] = layer.destination[0].wrapping_add(spacing);
                        parts[1] = Some((layer, false));
                    }
                }
                parts[2] = Some((icon, true));
                parts.into_iter().flatten()
            })
    }

    pub fn tick_icons(&mut self, ns: u64) -> bool {
        let mut changed = false;
        for (icon, clock) in self.icons.iter_mut().zip(&mut self.clocks) {
            changed |= icon.tick(clock, ns);
        }
        changed
    }
    pub fn apply(&mut self, command: Command<'_>) {
        let r = command.0;
        let data = &r[4..];
        let name = || data.split(|&b| b == 0).next().unwrap();
        match r[0] {
            0x0f | 0x10 | 0x11 | 0x16 => {
                self.portrait.clear();
                for actor in &mut self.actors {
                    actor.name.clear();
                    if r[0] != 0x11 {
                        actor.scale = 0;
                    }
                }
                if r[0] == 0x11 {
                    return;
                }
                self.background.clear();
                if matches!(r[0], 0x0f | 0x10) {
                    self.background.extend_from_slice(name());
                    self.mode = u8::from(r[0] == 0x10);
                    self.fill = None;
                } else {
                    self.mode = r[2];
                    self.fill = Some(u32::from_le_bytes(data.try_into().unwrap()));
                }
            }
            0xae => {
                self.background.clear();
                self.background.extend_from_slice(name());
            }
            0xb7 => self.script_flags[0] = r[3],
            0xb4 => {
                self.portrait.clear();
                self.portrait.extend_from_slice(name());
            }
            0x12 | 0x9c => {
                let actor = &mut self.actors[usize::from(r[2])];
                actor.name.clear();
                actor.name.extend_from_slice(name());
            }
            0x13 => {
                let actor = &mut self.actors[usize::from(r[2])];
                actor.scale = r[3];
                actor.center_x = i16::from_le_bytes([r[4], r[5]]);
                actor.top = i16::from_le_bytes([r[6], r[7]]);
            }
            _ => unreachable!(),
        }
    }
}

// 1001E0F0 / 1002AB10: the duration is for one half of a pulse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flash {
    pub color: [u8; 4],
    half_ms: u32,
    cycles: u8,
}
impl Flash {
    pub fn new(color: u8, count: u8, half_ms: u32) -> Option<Self> {
        let color = *[
            [255, 255, 255, 255],
            [255, 0, 0, 255],
            [0, 0, 255, 255],
            [0, 255, 0, 255],
        ]
        .get(color as usize)?;
        (half_ms != 0).then_some(Self {
            color,
            half_ms,
            cycles: count.max(1),
        })
    }
    pub fn duration_ms(self) -> u64 {
        u64::from(self.half_ms) * 2 * u64::from(self.cycles)
    }
    pub fn alpha(self, elapsed: u64) -> u8 {
        if elapsed >= self.duration_ms() {
            return 0;
        }
        let half = u64::from(self.half_ms);
        let alpha = (elapsed % half * 255 / half) as u8;
        if (elapsed / half).is_multiple_of(2) {
            alpha
        } else {
            255 - alpha
        }
    }
}

// 100248E0 / 1002A180 share the 22-glyph column limit and the
// 10023B90 list of characters that may hang past the column end.
fn hangs(code: u16) -> bool {
    matches!(
        code,
        0x8141
            | 0x8142
            | 0x8149
            | 0x816a
            | 0x8176
            | 0x8178
            | 0x8199
            | 0x81f4
            | 0x8148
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

pub fn vertical_row(
    mut data: &[u8],
    mut x: i32,
    mut glyph: impl FnMut(&[u8], i32, i32, u8) -> Result<(), String>,
) -> Result<i32, String> {
    let mut row = 0;
    let mut base = None;
    while !data.is_empty() {
        if let Some(rest) = data.strip_prefix(b"<") {
            data = rest;
            if let Some(start) = base.take() {
                let end = data
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .position(|p| p[0] == b'>')
                    .map(|n| n * 2)
                    .or_else(|| (data.last() == Some(&b'>')).then(|| data.len() - 1))
                    .ok_or("unterminated Omega ruby")?;
                if !end.is_multiple_of(2) {
                    return Err("invalid Omega ruby".into());
                }
                let top = (start + row) * 12 - 6 * (end as i32 / 2);
                for (i, pair) in data[..end].as_chunks::<2>().0.iter().enumerate() {
                    glyph(pair, x + 24, top + i as i32 * 12, 12)?;
                }
                data = &data[end + 1..];
                continue;
            }
            base = Some(row);
        }
        let pair = data.get(..2).ok_or("truncated Omega vertical glyph")?;
        data = &data[2..];
        let code = u16::from_be_bytes([pair[0], pair[1]]);
        if code == 0x8190 {
            x -= 42;
            row = 0;
            continue;
        }
        if row >= 22 && (row > 22 || !hangs(code)) {
            x -= 42;
            row = 0;
        }
        glyph(pair, x, row * 24, 24)?;
        row += 1;
    }
    if base.is_some() {
        return Err("missing Omega ruby reading".into());
    }
    Ok(x - 42)
}

/// 10023CE0: horizontal dialogue layout with 0x8190 line breaks, 22-glyph
/// wrapping with hanging punctuation (10023B90), and `<base<ruby>` annotations.
pub fn horizontal_row(
    mut data: &[u8],
    origin_x: i32,
    origin_y: i32,
    mut glyph: impl FnMut(&[u8], i32, i32, u8) -> Result<(), String>,
) -> Result<(), String> {
    let mut x = 0i32;
    let mut y = 0i32;
    let mut line_bytes = 0usize;
    let mut base: Option<(i32, i32)> = None;
    let is_lead = |b: u8| matches!(b, 0x81..=0x9f | 0xe0..=0xfc);
    while !data.is_empty() {
        if let Some(rest) = data.strip_prefix(b"<") {
            data = rest;
            if let Some((start_x, start_y)) = base.take() {
                let mut end = 0usize;
                while end < data.len() && data[end] != b'>' {
                    end += if is_lead(data[end]) { 2 } else { 1 };
                }
                if end >= data.len() || data[end] != b'>' {
                    return Err("unterminated Omega ruby".into());
                }
                let ruby = &data[..end];
                let mut ruby_count = 0i32;
                let mut walk = ruby;
                while !walk.is_empty() {
                    let step = if is_lead(walk[0]) { 2 } else { 1 };
                    if walk.len() < step {
                        return Err("invalid Omega ruby".into());
                    }
                    ruby_count += 1;
                    walk = &walk[step..];
                }
                let span_end = if start_y == y { x } else { start_x + 24 };
                let left = (start_x + span_end) / 2 - ruby_count * 6;
                let mut rx = left;
                let mut walk = ruby;
                while !walk.is_empty() {
                    let step = if is_lead(walk[0]) { 2 } else { 1 };
                    glyph(&walk[..step], origin_x + rx, origin_y + start_y - 12, 12)?;
                    rx += 12;
                    walk = &walk[step..];
                }
                data = &data[end + 1..];
                continue;
            }
            base = Some((x, y));
            continue;
        }
        let (chunk, code, advance, bytes_count) = if is_lead(data[0]) {
            let pair = data.get(..2).ok_or("truncated Omega dialogue glyph")?;
            data = &data[2..];
            let code = u16::from_be_bytes([pair[0], pair[1]]);
            if code == 0x8190 {
                y += 42;
                x = 0;
                line_bytes = 0;
                continue;
            }
            (pair, Some(code), 24i32, 2usize)
        } else {
            let single = &data[..1];
            data = &data[1..];
            if single[0] == b'\n' {
                y += 42;
                x = 0;
                line_bytes = 0;
                continue;
            }
            (single, None, 12i32, 1usize)
        };
        glyph(chunk, origin_x + x, origin_y + y, 24)?;
        x += advance;
        line_bytes += bytes_count;
        if let Some(next_pair) = data.get(..2)
            && next_pair == [0x81, 0x90]
        {
            data = &data[2..];
            y += 42;
            x = 0;
            line_bytes = 0;
            continue;
        }
        if line_bytes > 42 {
            if let Some(next_pair) = data.get(..2)
                && is_lead(next_pair[0])
                && hangs(u16::from_be_bytes([next_pair[0], next_pair[1]]))
            {
                glyph(next_pair, origin_x + x, origin_y + y, 24)?;
                data = &data[2..];
            }
            y += 42;
            x = 0;
            line_bytes = 0;
        }
        let _ = code;
    }
    if base.is_some() {
        return Err("missing Omega ruby reading".into());
    }
    Ok(())
}

#[test]
fn horizontal_dialogue_handles_ruby_breaks_and_hanging_punctuation() {
    let mut data = [0x82, 0xa0].repeat(22);
    data.extend_from_slice(b"\x81\x42\x82\xa2\x81\x90<\x82\xa4<\x82\xa6>");
    let mut points = Vec::new();
    horizontal_row(&data, 340, 572, |_, x, y, size| {
        points.push((x, y, size));
        Ok(())
    })
    .unwrap();
    // 22 base glyphs + 1 hanging period on row 0, next glyph on row 1, ruby pair on row 2.
    assert_eq!(points[21], (340 + 21 * 24, 572, 24));
    assert_eq!(points[22], (340 + 22 * 24, 572, 24));
    assert_eq!(points[23], (340, 572 + 42, 24));
    assert_eq!(points[24], (340, 572 + 84, 24));
    assert_eq!(points[25], (340 + 6, 572 + 84 - 12, 12));
}

#[test]
fn vertical_columns_keep_punctuation_and_center_ruby() {
    let mut data = [0x82, 0xa0].repeat(22);
    data.extend_from_slice(b"\x81\x42\x82\xa2\x81\x90<\x82\xa4<\x82\xa6>");
    let mut points = vec![];
    let end = vertical_row(&data, 1200, |_, x, y, size| {
        points.push((x, y, size));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        &points[22..],
        &[(1200, 528, 24), (1158, 0, 24), (1116, 0, 24), (1140, 6, 12)]
    );
    assert_eq!(end, 1074);
    for raw in [b"\x82".as_slice(), b"<\x82\xa0", b"<\x82\xa0<\x82\xa2"] {
        assert!(vertical_row(raw, 1200, |_, _, _, _| Ok(())).is_err());
    }
}

#[test]
fn icon_clocks_are_independent_and_use_strict_frame_boundaries() {
    let mut stage = Stage::default();
    for (i, kind) in [0, 1, 9, 10, 11, 12, 18, 19, 30].into_iter().enumerate() {
        let icon = Icon::decode(&[
            0xb1, 20, i as u8, kind, 100, 0, 40, 0, 1, 0, 0, 0, 255, 0, 0, 0, 100, 0, 0, 0,
        ])
        .unwrap();
        stage.set_icon(i, icon);
    }
    stage.tick_icons(50_000_000);
    assert_eq!(stage.icons[4].destination, [124, 52, 66, 54]);
    assert_eq!(stage.icons[4].alpha, 255);
    assert_eq!(stage.icons[5].destination, [76, 52, 66, 54]);
    assert_eq!(stage.icons[6].destination[3], 51);
    stage.tick_icons(50_000_000);
    assert_eq!(stage.icons[0].source[1], 0);
    stage.tick_icons(1_000_000);
    assert_eq!(stage.icons[0].source[1], 59);
    assert_eq!(stage.icons[7].source[1], 111);
    assert_eq!(stage.icons[8].source[1], 646);
    stage.tick_icons(101_000_000);
    assert_eq!(stage.icons[1].source[1], 118);
    assert_eq!(stage.icons[2].source[1], 156);
    assert_eq!(stage.icons[7].source[1], 0);
    assert_eq!(stage.icons[8].source[1], 510);
    stage.tick_icons(101_000_000);
    assert_eq!(stage.icons[1].source[1], 0);
    assert_eq!(stage.icons[3].source[1], 78);
}

#[test]
fn centered_and_drifting_icons_keep_their_starting_anchor() {
    let make = |kind, repeat| {
        Icon::decode(&[
            0xb1, 20, 0, kind, 100, 0, 100, 0, repeat, 0, 0, 0, 0, 0, 0, 0, 100, 0, 0, 0,
        ])
        .unwrap()
    };
    let mut stage = Stage::default();
    for (slot, kind) in [2, 13, 14, 15, 28, 29].into_iter().enumerate() {
        stage.set_icon(slot, make(kind, 0));
    }
    stage.tick_icons(50_000_000);
    assert_eq!(stage.icons[0].destination, [93, 87, 15, 26]);
    assert_eq!(stage.icons[1].destination, [90, 88, 21, 24]);
    assert_eq!(stage.icons[2].source, [390, 398, 42, 48]);
    assert_eq!(stage.icons[5].destination, [82, 77, 36, 46]);
    stage.tick_icons(50_000_000);
    assert_eq!(stage.icons[3].destination[1], 124);
    assert_eq!(stage.icons[4].alpha, 255);
    assert_eq!(stage.icons[5].alpha, 0);
    stage.tick_icons(100_000_000);
    assert_eq!(stage.icons[0].alpha, 0);
    for i in 0..8 {
        stage.set_icon(i, make(20 + i as u8, 1));
    }
    stage.tick_icons(50_000_000);
    assert_eq!(
        stage.icons[..6]
            .iter()
            .map(|i| i.destination[0])
            .collect::<Vec<_>>(),
        [121, 78, 118, 82, 111, 88]
    );
    assert_eq!(stage.icons[4].destination[3], 36);
    stage.tick_icons(51_000_000);
    assert_eq!(stage.icons[6].alpha, 255);
    stage.tick_icons(50_000_000);
    assert_eq!(stage.icons[0].destination[0], 121);
    for expected in [0, 255, 0, 255, 255] {
        stage.tick_icons(101_000_000);
        assert_eq!(stage.icons[7].alpha, expected);
    }
}

#[test]
fn bubble_expands_from_the_correct_corner_before_drawing_the_symbol() {
    for (kind, x, y) in [
        (3, 169, 121),
        (4, 155, 121),
        (5, 149, 130),
        (6, 135, 130),
        (7, 151, 123),
        (8, 137, 123),
        (31, 150, 112),
        (32, 126, 114),
        (34, 148, 128),
        (35, 136, 126),
    ] {
        let icon = Icon::decode(&[
            0xb1, 20, 0, kind, 100, 0, 100, 0, 0, 0, 0, 0, 255, 0, 0, 0, 100, 0, 0, 0,
        ])
        .unwrap();
        let mut stage = Stage::default();
        stage.set_icon(0, icon);
        stage.tick_icons(50_000_000);
        let (bubble, shaken) = stage.icon_parts().next().unwrap();
        assert!(!shaken);
        assert_eq!(
            bubble.destination,
            [
                if matches!(kind, 4 | 6 | 8 | 32 | 35) {
                    173
                } else {
                    100
                },
                161,
                73,
                61
            ]
        );
        assert_eq!(stage.icons[0].alpha, 0);
        stage.tick_icons(51_000_000);
        stage.tick_icons(100_000_000);
        let mut visible = Stage::default();
        visible.sync_icons(&stage);
        let mut layers = visible.icon_parts();
        assert_eq!(layers.next().unwrap().0.destination, [100, 100, 146, 122]);
        let (symbol, shaken) = layers.next().unwrap();
        assert!(shaken);
        assert_eq!(&symbol.destination[..2], &[x, y]);
        assert_eq!(symbol.alpha, 255);
        if kind >= 31 {
            for _ in 0..3 {
                stage.tick_icons(101_000_000);
            }
            assert_eq!(
                stage.icons[0].source[1],
                match kind {
                    31 => 356,
                    32 => 774,
                    _ => 419,
                }
            );
        }
    }
}

#[test]
fn paired_icons_have_fixed_spacing_and_distinct_pulse_depth() {
    for (kind, gap, width) in [(16, 58, 29), (17, 58, 49), (33, 46, 0)] {
        let mut stage = Stage::default();
        stage.set_icon(
            0,
            Icon::decode(&[
                0xb1, 20, 0, kind, 100, 0, 100, 0, 1, 0, 0, 0, 0, 0, 0, 0, 100, 0, 0, 0,
            ])
            .unwrap(),
        );
        stage.tick_icons(101_000_000);
        stage.tick_icons(50_000_000);
        let mut parts = stage.icon_parts();
        let first = parts.next().unwrap().0;
        let second = parts.next().unwrap().0;
        assert_eq!(second.destination[0] - first.destination[0], gap);
        assert_eq!(first.destination[2], width);
    }
}
