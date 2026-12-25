//! E2 modes 1F (tint), 20 (positioned dialogue) and 22 (slot clock).
use super::*;
use system_epsilon::narration::Command;

type Output = Result<Option<Arc<Vec<u8>>>, String>;

#[derive(Default)]
struct Slot {
    start: [i16; 8],
    current: [i16; 8],
    end: [i16; 8],
    alpha: i16,
    inverse_alpha: i16,
    alpha_from: (u32, i16),
    alpha_to: Option<(u32, i16, u32, u32)>,
    duration: u32,
    clock: Option<u32>,
    fade: Option<(u32, u32, bool)>,
}

impl Slot {
    // 0045A690: the fade and rectangle clocks start on different commands.
    fn sample(&mut self, now: u32, curve: u8) -> bool {
        let Some(started) = self.clock else {
            return false;
        };
        let old = (self.current, self.alpha);
        if let Some((angle, to, start, ms)) = self.alpha_to {
            let elapsed = now.wrapping_sub(start);
            let (first, from) = self.alpha_from;
            self.alpha = if elapsed > ms {
                to
            } else {
                let degrees = i64::from(first)
                    + (i64::from(angle) - i64::from(first)) * i64::from(elapsed)
                        / (i64::from(ms) + 1);
                from + ((degrees as f64).to_radians().sin() * f64::from(to - from)) as i16
            };
        }
        if let Some((start, ms, out)) = self.fade {
            let elapsed = now.wrapping_sub(start);
            let a = if elapsed > ms {
                255
            } else {
                (u64::from(elapsed) * 255 / (u64::from(ms) + 1)) as i16
            };
            if (out && self.alpha > 0) || (!out && self.alpha < 255) {
                self.alpha = if out { 255 - a } else { a };
            }
        }
        if self.duration != 0 {
            let elapsed = u64::from(now.wrapping_sub(started));
            let divisor = u64::from(self.duration) + 1;
            let angle = (elapsed * 90 / divisor).min(90);
            let weight = if (1..=4).contains(&curve) {
                if angle == 0 {
                    return old.1 != self.alpha;
                }
                // 0046E790 builds a degree-indexed sine table.
                let degrees = angle + if curve.is_multiple_of(2) { 90 } else { 0 };
                let sine = (degrees as f64).to_radians().sin();
                Some(if curve >= 3 {
                    (sine * 10.0).log10()
                } else {
                    sine
                })
            } else {
                None
            };
            for ((&from, &to), value) in self.start.iter().zip(&self.end).zip(&mut self.current) {
                if from == to {
                    continue;
                }
                let delta = i64::from(to) - i64::from(from);
                *value = if let Some(t) = weight {
                    let n = if curve == 4 {
                        f64::from(to) - delta as f64 * t
                    } else {
                        f64::from(from) + delta as f64 * t
                    } as i16;
                    if delta > 0 { n.min(to) } else { n.max(to) }
                } else {
                    (i64::from(from) + delta * elapsed.min(divisor) as i64 / divisor as i64) as i16
                };
            }
        }
        old != (self.current, self.alpha)
    }

    fn draw(&self, commands: &mut Vec<SceneCommand>, i: usize, frame: &TextureFrame) -> bool {
        let [x, y, w, h, sx, sy, sw, sh] = self.current.map(i32::from);
        // 40CE90 rejects empty rectangles; 40D8B0 rejects just this blit.
        // The log curve can briefly produce negative source extents.
        if self.alpha <= 0 || w <= 0 || h <= 0 || sw <= 0 || sh <= 0 {
            return false;
        }
        // 40CE90 intersects an unscaled destination with the viewport before
        // checking source bounds. A taller image can pan past the bottom.
        let (x, y, w, h, sx, sy, sw, sh) = if (w, h) == (sw, sh) {
            let left = x.max(0);
            let top = y.max(0);
            let width = (x + w).min(800) - left;
            let height = (y + h).min(600) - top;
            if width <= 0 || height <= 0 {
                return false;
            }
            (
                left,
                top,
                width,
                height,
                sx + left - x,
                sy + top - y,
                width,
                height,
            )
        } else {
            (x, y, w, h, sx, sy, sw, sh)
        };
        if sx < 0 || sy < 0 || sx + sw > frame.width as i32 || sy + sh > frame.height as i32 {
            return false;
        }
        let id = format!("narration/slot{i}.bmp");
        commands.push(SceneCommand::UploadTexture {
            resource_id: id.clone(),
            frame: frame.clone(),
        });
        commands.push(SceneCommand::Sprite {
            id: format!("slot{i}"),
            texture_id: id,
            source: Some(RectI::new(sx, sy, sw as u32, sh as u32)),
            destination: RectI::new(x, y, w as u32, h as u32),
            opacity: f32::from(self.alpha.min(255)) / 255.0,
            blend: BlendMode::Alpha,
        });
        true
    }
}

enum Reveal {
    Prepare,
    Window,
    Glyph,
    Delay(u32),
    Read(u32),
}

struct Dialogue {
    at: (i32, i32),
    bytes: Vec<u8>,
    encoding: &'static Encoding,
    replacement: Option<String>,
    shown: usize,
    phase: Reveal,
    window: TextureFrame,
    tiled: bool,
}

impl Dialogue {
    fn new(
        x: i16,
        y: i16,
        bytes: &[u8],
        encoding: &'static Encoding,
        index: u8,
        renderer: &mut Renderer,
    ) -> Result<Self, String> {
        if bytes.is_empty() || !bytes.len().is_multiple_of(2) || bytes.contains(&0) {
            return Err("invalid E2 positioned text length".into());
        }
        // 00450AC9 reuses the previous surface for the variable-size window.
        let tiled = index == 5;
        let number = if tiled {
            u16::from(index)
        } else {
            u16::from(index) + 1
        };
        let name = format!("window_{number:02}.bmp");
        let window = renderer.bitmap("system", name.as_bytes())?;
        Ok(Self {
            at: (x.into(), y.into()),
            bytes: bytes.to_vec(),
            encoding,
            replacement: None,
            shown: 0,
            phase: Reveal::Prepare,
            window,
            tiled,
        })
    }

    fn frame(&self, commands: &mut Vec<SceneCommand>) {
        let (x, y) = self.at;
        let name = "narration/window.bmp";
        commands.push(SceneCommand::UploadTexture {
            resource_id: name.into(),
            frame: self.window.clone(),
        });
        if !self.tiled {
            sprite(
                commands,
                name,
                RectI::new(0, 0, self.window.width, self.window.height),
                x,
                y,
            );
            return;
        }
        let mut rows = 1;
        let mut width = 0;
        let mut columns = 0;
        for &pair in self.bytes.as_chunks::<2>().0 {
            if pair == [0x81, 0x90] {
                rows += 1;
                width = 0;
            } else {
                width += 1;
                columns = columns.max(width);
            }
        }
        let mut tile = |sx, sy, w, h, dx, dy| {
            sprite(commands, name, RectI::new(sx, sy, w, h), x + dx, y + dy);
        };
        // The sides are 8 pixels; the centre repeats in 28 x 38 pieces on
        // a 34-pixel row pitch (00450BA1..00450EA4).
        for row in 0..rows {
            let dy = 8 + row * 34;
            tile(0, 8, 8, 38, 0, dy);
            for col in 0..columns {
                tile(8, 8, 28, 38, 8 + col * 28, dy);
            }
            tile(52, 8, 8, 38, 8 + columns * 28, dy);
        }
        for (sy, dy) in [(0, 0), (46, 8 + rows * 34)] {
            tile(0, sy, 8, 8, 0, dy);
            for col in 0..columns {
                tile(8, sy, 28, 8, 8 + col * 28, dy);
            }
            tile(52, sy, 8, 8, 8 + columns * 28, dy);
        }
    }

    fn draw(
        &self,
        renderer: &mut Renderer,
        commands: &mut Vec<SceneCommand>,
    ) -> Result<(), String> {
        if matches!(self.phase, Reveal::Prepare | Reveal::Window) {
            return Ok(());
        }
        self.frame(commands);
        if self.shown == 0 {
            return Ok(());
        }
        let chinese = self.encoding == GBK || self.encoding == GB18030;
        if renderer
            .text
            .as_ref()
            .is_none_or(|text| text.chinese != chinese)
        {
            if let Some(text) = &mut renderer.text {
                commands.extend(text.scene.clear());
            }
            renderer.text = Some(Text::new(chinese)?);
        }
        let text = renderer.text.as_mut().unwrap();
        let (x, y) = self.at;
        let (x, mut y) = if self.tiled {
            (x + 15, y + 14)
        } else {
            (x + 32, y + 30)
        };
        let mut regions = Vec::new();
        let mut add_line =
            |bytes: &[u8], encoding: &'static Encoding, y: i32| -> Result<(), String> {
                if crate::render::blank_line(bytes, encoding) {
                    return Ok(());
                }
                let line = text.region(bytes, encoding, RectI::new(x, y, 800, 36))?;
                let mut shadow = line.clone();
                shadow.translation = (x + 3, y + 2);
                shadow.rgba = BLACK;
                shadow.request.key.push_str("-shadow");
                regions.extend([shadow, line]);
                Ok(())
            };
        if let Some(line) = &self.replacement {
            for row in line.lines() {
                add_line(row.as_bytes(), encoding_rs::UTF_8, y)?;
                y += 36;
            }
        } else {
            let mut start = 0;
            for end in (0..=self.shown).step_by(2) {
                if end != self.shown && self.bytes[end..end + 2] != [0x81, 0x90] {
                    continue;
                }
                add_line(&self.bytes[start..end], self.encoding, y)?;
                start = end + 2;
                y += 36;
            }
        }
        commands.extend(
            text.scene
                .frame_scaled(&regions, 1.0)
                .map_err(|e| e.to_string())?,
        );
        Ok(())
    }
}

enum Wait {
    Clock {
        start: u32,
        duration: u32,
    },
    ClockDone,
    Text(Dialogue),
    Tint {
        start: Option<u32>,
        duration: u32,
        argb: [u8; 4],
        slot: u8,
    },
    CommitTint {
        slot: u8,
        frame: TextureFrame,
    },
    Activate(u8),
}

pub(crate) struct Narration {
    slots: [Slot; 5],
    curve: u8,
    fading: bool,
    window: u8,
    wait: Option<Wait>,
    auto: bool,
    speed: i8,
}

impl Default for Narration {
    fn default() -> Self {
        Self {
            slots: Default::default(),
            curve: 0,
            fading: false,
            window: 0,
            wait: None,
            auto: false,
            speed: 50,
        }
    }
}

impl Narration {
    pub(crate) fn replace_text(
        &mut self,
        line: String,
        now: u32,
        renderer: &mut Renderer,
    ) -> Output {
        let Some(Wait::Text(d)) = &mut self.wait else {
            return Err("no active positioned text".into());
        };
        d.replacement = Some(line);
        d.shown = d.bytes.len();
        d.phase = Reveal::Read(now);
        self.draw(renderer)
    }

    pub(crate) fn waiting(&self) -> bool {
        self.wait.is_some()
    }

    pub(crate) fn set_playback(&mut self, auto: bool, speed: i8) {
        self.auto = auto;
        self.speed = speed;
    }

    fn draw(&self, renderer: &mut Renderer) -> Output {
        // 45A060 records the first loaded slot's unclipped destination;
        // the dirty rectangle sent to the screen is a separate union.
        if renderer.dialect == Dialect::E2
            && let Some(i) = renderer.slots[..self.slots.len()]
                .iter()
                .position(Option::is_some)
        {
            let [x, y, w, h, ..] = self.slots[i].current.map(i32::from);
            renderer.drawing_region = [x, y, x + w, y + h];
        }
        let mut commands = renderer.planes.backdrop();
        for (i, (slot, frame)) in self.slots.iter().zip(&renderer.slots).enumerate() {
            if slot.clock.is_some()
                && let Some(frame) = frame
            {
                slot.draw(&mut commands, i, frame);
            }
        }
        if let Some(Wait::Text(dialogue)) = &self.wait {
            dialogue.draw(renderer, &mut commands)?;
        }
        let frame = renderer.capture(commands)?;
        Ok(Some(if let Some(angle) = renderer.page_angle {
            Arc::new(rotate_page(&frame, angle))
        } else {
            frame
        }))
    }

    fn stamp(&self, renderer: &mut Renderer, requested: Option<usize>) -> Result<(), String> {
        let indices = requested.map_or(1..5, |i| i..i + 1);
        let mut commands = Vec::new();
        for i in indices {
            if let Some(frame) = &renderer.slots[i]
                && (requested.is_some() || self.slots[i].clock.is_some())
                && self.slots[i].alpha > 0
            {
                if commands.is_empty() {
                    commands = renderer.planes.backdrop();
                }
                self.slots[i].draw(&mut commands, i, frame);
            }
        }
        if !commands.is_empty() {
            let pixels = Arc::unwrap_or_clone(renderer.capture(commands)?);
            renderer.planes.front =
                TextureFrame::from_vec(800, 600, pixels).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub(crate) fn apply(
        &mut self,
        command: Command<'_>,
        now_ms: u32,
        encoding: &'static Encoding,
        renderer: &mut Renderer,
    ) -> Output {
        if self.waiting() {
            return Err("E2 narration command during native wait".into());
        }
        match command {
            Command::Place { slot, rects, alpha } => {
                let s = &mut self.slots[usize::from(slot)];
                s.start = rects;
                s.current = rects;
                s.alpha = alpha;
                s.inverse_alpha = 255i16.wrapping_sub(alpha);
            }
            Command::Motion {
                slot,
                curve,
                target,
                ms,
            } => {
                self.curve = curve;
                let s = &mut self.slots[usize::from(slot)];
                s.end = target;
                s.duration = ms;
            }
            Command::AlphaStart { slot, angle, value } => {
                let s = &mut self.slots[usize::from(slot)];
                s.alpha_from = (angle, value);
                s.alpha = value;
                s.alpha_to = None;
            }
            Command::AlphaMotion {
                slot,
                angle,
                value,
                ms,
            } => {
                let s = &mut self.slots[usize::from(slot)];
                s.alpha_to = Some((angle, value, now_ms, ms));
                self.fading = true;
            }
            Command::Fade { slot, out, ms } => {
                let s = &mut self.slots[usize::from(slot)];
                s.fade = Some((now_ms, ms, out));
                s.alpha = if out { 255 } else { 0 };
                self.fading = true;
            }
            Command::Start { slot } => {
                self.slots[usize::from(slot)].clock = Some(now_ms);
                return self.draw(renderer);
            }
            Command::Wait { slot, ms } => {
                let start = self.slots[usize::from(slot)].clock.unwrap_or(0);
                self.wait = Some(Wait::Clock {
                    start,
                    duration: ms,
                });
            }
            Command::Stamp { slot } => {
                let i = usize::from(slot);
                if renderer.slots[i].is_none() {
                    return Err(format!("unloaded E2 slot {i}"));
                }
                self.stamp(renderer, Some(i))?;
                return Ok(Some(renderer.current_frame()));
            }
            Command::Restore => {
                renderer.planes.front = renderer
                    .planes
                    .base
                    .clone()
                    .ok_or("missing E2 restore plane")?;
                renderer.slots.fill(None);
                return Ok(Some(renderer.current_frame()));
            }
            Command::Reset => {
                self.slots = Default::default();
                renderer.slots.fill(None);
                return Ok(Some(renderer.current_frame()));
            }
            Command::Text { x, y, bytes } => {
                let dialogue = Dialogue::new(x, y, bytes, encoding, self.window, renderer)?;
                // Mode 20 commits and releases secondary slots; slot zero
                // continues moving behind the dialogue.
                self.stamp(renderer, None)?;
                renderer.slots[1..].fill(None);
                self.wait = Some(Wait::Text(dialogue));
            }
            Command::Tint { slot, ms, argb } => {
                if ms == 0 {
                    return Err("zero E2 tint divisor".into());
                }
                self.wait = Some(Wait::Tint {
                    start: None,
                    duration: ms,
                    argb,
                    slot,
                });
            }
        }
        Ok(None)
    }

    pub(crate) fn tick(&mut self, now_ms: u32, advance: bool, renderer: &mut Renderer) -> Output {
        let mut dirty = false;
        for (slot, image) in self.slots.iter_mut().zip(&renderer.slots) {
            if image.is_some() {
                dirty |= slot.sample(now_ms, self.curve);
            }
        }
        match &mut self.wait {
            None => {}
            Some(Wait::Clock { start, duration }) => {
                if advance {
                    for (slot, image) in self.slots.iter_mut().zip(&renderer.slots) {
                        if image.is_none() {
                            continue;
                        }
                        slot.current = slot.end;
                        slot.duration = 0;
                        if let Some((_, value, _, _)) = slot.alpha_to.take() {
                            slot.alpha = value;
                            continue;
                        }
                        if self.fading {
                            slot.alpha = if slot.fade.is_some_and(|(_, _, out)| out) {
                                0
                            } else {
                                slot.inverse_alpha
                            };
                        }
                    }
                    dirty = true;
                }
                if advance || now_ms.wrapping_sub(*start) >= *duration {
                    self.wait = Some(Wait::ClockDone);
                }
            }
            Some(Wait::ClockDone) => {
                self.fading = false;
                self.wait = None;
            }
            Some(Wait::Text(d)) => match d.phase {
                Reveal::Prepare => d.phase = Reveal::Window,
                Reveal::Window => {
                    d.phase = Reveal::Glyph;
                    dirty = true;
                }
                Reveal::Delay(start) => {
                    if advance || now_ms.wrapping_sub(start) > 40 {
                        d.phase = Reveal::Glyph;
                    }
                }
                Reveal::Glyph => {
                    d.shown = if advance { d.bytes.len() } else { d.shown + 2 };
                    if d.bytes.get(d.shown..d.shown + 2) == Some(&[0x81, 0x90]) {
                        d.shown += 2;
                    }
                    if d.shown == d.bytes.len() {
                        d.phase = Reveal::Read(now_ms);
                    } else if (0..100).contains(&self.speed) {
                        d.phase = Reveal::Delay(now_ms);
                    }
                    dirty = true;
                }
                Reveal::Read(start) => {
                    if advance || self.auto && now_ms.wrapping_sub(start) > 1000 {
                        self.window = self.window.wrapping_add(1);
                        self.wait = None;
                        dirty = true;
                    }
                }
            },
            Some(Wait::Tint {
                start,
                duration,
                argb,
                slot,
            }) => {
                let Some(began) = *start else {
                    *start = Some(now_ms);
                    return Ok(None);
                };
                let progress =
                    (u64::from(now_ms.wrapping_sub(began)) * 255 / u64::from(*duration)).min(255);
                let [a, r, g, b] = *argb;
                let mut pixels = renderer.planes.front.rgba8.as_slice().to_vec();
                for p in pixels.as_chunks_mut::<4>().0 {
                    for (c, tint) in p.iter_mut().zip([r, g, b]) {
                        let v = u64::from(*c);
                        let end = (v * u64::from(255 - a) + u64::from(tint) * u64::from(a)) / 255;
                        *c = ((v * (255 - progress) + end * progress) / 255) as u8;
                    }
                }
                if progress == 255 {
                    let frame = TextureFrame::from_vec(800, 600, pixels.clone())
                        .map_err(|e| e.to_string())?;
                    self.wait = Some(Wait::CommitTint { slot: *slot, frame });
                }
                return Ok(Some(Arc::new(pixels)));
            }
            Some(Wait::CommitTint { slot, frame }) => {
                renderer.planes.front = frame.clone();
                renderer.planes.base = Some(frame.clone());
                self.wait = Some(Wait::Activate(*slot));
            }
            Some(Wait::Activate(slot)) => {
                self.slots[usize::from(*slot)].clock.get_or_insert(0);
                self.wait = None;
                dirty = true;
            }
        }
        if dirty { self.draw(renderer) } else { Ok(None) }
    }
}

// 48F02B transforms the 800x600 intermediate corners to a 960x720
// parallelogram centered at (350,350). Invert that transform for sampling.
fn rotate_page(src: &[u8], degrees: u32) -> Vec<u8> {
    let (sin, cos) = f64::from(degrees).to_radians().sin_cos();
    let mut output = [0, 0, 0, 255].repeat(800 * 600);
    for (y, row) in output.as_chunks_mut::<{ 800 * 4 }>().0.iter_mut().enumerate() {
        let dy = (y as f64 - 350.0) / 1.2;
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let dx = (x as f64 - 350.0) / 1.2;
            let u = (400.0 + cos * dx + sin * dy).floor() as i32;
            let v = (300.0 - sin * dx + cos * dy).floor() as i32;
            if (0..800).contains(&u) && (0..600).contains(&v) {
                let at = ((v * 800 + u) * 4) as usize;
                pixel.copy_from_slice(&src[at..at + 4]);
            }
        }
    }
    output
}

#[test]
fn e1_rotated_page_keeps_native_pivot() {
    let mut pixels = vec![0; 800 * 600 * 4];
    pixels[(300 * 800 + 400) * 4] = 123;
    assert_eq!(rotate_page(&pixels, 345)[(350 * 800 + 350) * 4], 123);
    let mut slot = Slot {
        clock: Some(0),
        alpha_to: Some((90, 255, 0, 99)),
        ..Default::default()
    };
    slot.sample(50, 0);
    assert_eq!(slot.alpha, 180);
    slot.sample(100, 0);
    assert_eq!(slot.alpha, 255);
}

#[test]
fn e2_region_uses_first_loaded_slot_without_clipping() {
    let mut renderer = Renderer::new(std::path::Path::new("."), Dialect::E2).unwrap();
    let mut narration = Narration::default();
    for index in [1, 3] {
        renderer.slots[index] = Some(TextureFrame::from_vec(1, 1, vec![255; 4]).unwrap());
        narration.slots[index].current = [-5, 3, 420, 600, 0, 0, 1, 1];
    }
    narration.slots[3].current[0] = 190;
    narration.draw(&mut renderer).unwrap();
    assert_eq!(renderer.drawing_region, [-5, 3, 415, 603]);
    renderer.slots[1] = None;
    narration.draw(&mut renderer).unwrap();
    assert_eq!(renderer.drawing_region, [190, 3, 610, 603]);
}

#[test]
fn e2_tall_slot_pans_without_sampling_past_bottom() {
    let mut renderer = Renderer::new(std::path::Path::new("."), Dialect::E2).unwrap();
    let mut pixels = vec![0; 440 * 720 * 4];
    for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        pixel.copy_from_slice(&[(i / 440 % 256) as u8, 1, 2, 255]);
    }
    let frame = TextureFrame::from_vec(440, 720, pixels).unwrap();
    let mut slot = Slot {
        start: [180, 0, 440, 720, 0, 100, 440, 720],
        end: [180, 0, 440, 720, 0, 0, 440, 720],
        alpha: 255,
        clock: Some(0),
        duration: 2500,
        ..Default::default()
    };
    slot.current = slot.start;
    // 45A690 truncates the displacement with a 2501 ms divisor.
    for (ms, offset) in [(0, 100), (1250, 51), (2500, 1), (2501, 0)] {
        slot.sample(ms, 0);
        let mut commands = renderer.planes.backdrop();
        assert!(slot.draw(&mut commands, 0, &frame));
        let image = renderer.capture(commands).unwrap();
        assert_eq!(image[180 * 4], offset);
        assert_eq!(image[(599 * 800 + 619) * 4], offset + 87);
        assert_eq!(image[(599 * 800 + 620) * 4 + 1], 0);
    }
    let mut commands = Vec::new();
    slot.current = [180, 0, 440, 720, 0, 121, 440, 720];
    assert!(!slot.draw(&mut commands, 0, &frame));
    assert!(commands.is_empty());
    slot.current = [-20, -30, 440, 720, -20, -30, 440, 720];
    assert!(slot.draw(&mut commands, 0, &frame));
    assert!(
        matches!(commands.last(),Some(SceneCommand::Sprite{source:Some(src),destination:dst,..}) if *src==RectI::new(0,0,420,600)&&src==dst)
    );
    commands.clear();
    slot.current = [800, 0, 440, 720, 0, 200, 440, 720];
    assert!(!slot.draw(&mut commands, 0, &frame));
    assert!(commands.is_empty());
}

#[test]
fn log_pan_rejects_only_out_of_range_samples_then_reappears() {
    for (width, height, start, end, duration, first, last) in [
        (
            400,
            1110,
            [600, 0, 400, 600, 0, 510, 400, 600],
            [324, 0, 400, 600, 0, 0, 400, 600],
            1000,
            23,
            66,
        ),
        (
            800,
            600,
            [0, 0, 800, 600, 0, 0, 800, 600],
            [0, 0, 800, 600, 100, 80, 600, 440],
            550,
            7,
            36,
        ),
        (
            800,
            600,
            [0, 0, 800, 600, 0, 0, 800, 60],
            [0, 0, 800, 600, 0, 0, 800, 600],
            200,
            3,
            11,
        ),
    ] {
        let image = TextureFrame::from_vec(width, height, vec![255; (width * height * 4) as usize])
            .unwrap();
        let mut slot = Slot {
            start,
            current: start,
            end,
            duration,
            clock: Some(0),
            alpha: 255,
            ..Default::default()
        };
        let mut commands = Vec::new();
        for time in [first, last, last + 1, duration + 1] {
            slot.sample(time, 3);
            let displayed = slot.draw(&mut commands, 0, &image);
            assert_eq!(displayed, time > last, "{duration}ms at {time}");
            assert_eq!(commands.is_empty(), !displayed);
            commands.clear();
        }
        assert_eq!(slot.current, end);
    }
}
