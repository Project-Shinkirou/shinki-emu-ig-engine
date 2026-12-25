//! E1 day display (4882b0) and two eyecatches (492350).
use crate::render::image_asset;
use roukaku_media_core::TextureFrame;
use shinki_emu_sdk::runtime::{KeyCode, KeyState, RuntimeEvent};
use std::{path::Path, sync::Arc};
use system_epsilon::control::State;

type Frame = Arc<Vec<u8>>;
const WIDTH: usize = 800;
const HEIGHT: usize = 600;

enum Art {
    Day {
        parts: TextureFrame,
        date: TextureFrame,
    },
    Eye {
        words: TextureFrame,
        left: bool,
    },
}

#[derive(Clone, Copy)]
enum Phase {
    In,
    Rule,
    Reveal,
    Hold,
    Out,
    Exit,
}

pub(crate) struct Cards {
    base: Frame,
    previous: Option<Frame>,
    art: Art,
    phase: Phase,
    elapsed: u32,
    held: bool,
}

impl Cards {
    pub(crate) fn new(root: &Path, tag: u8, _a: u8, b: u8, state: &State) -> Result<Self, String> {
        let load = |name: &str, width, height| {
            let file = format!("system/{name}");
            image_asset(root, &file, Some((width, height))).map_err(|e| format!("E1 {file}: {e}"))
        };
        // 46b38e does not transfer either operand. 48844d uses the signed
        // section byte previously set by 33h. 46b42a uses byte 3 directly.
        let (background, art) = match tag {
            0x59 => {
                let name = format!("daydisp_{:02}.bmp", state.section() as i8);
                (
                    "daydisp_base.bmp",
                    Art::Day {
                        parts: load("day_p.bmp", 760, 46)?,
                        date: load(&name, 760, 124)?,
                    },
                )
            }
            0x35 if b <= 1 => {
                let (base, words) = if b == 0 {
                    ("eye_base.bmp", "eye_t.bmp")
                } else {
                    ("eye_base02.bmp", "eye_t02.bmp")
                };
                (
                    base,
                    Art::Eye {
                        words: load(words, 362, 140)?,
                        left: b == 1,
                    },
                )
            }
            _ => return Err(format!("E1 unsupported card {tag:02x}, selector {b:02x}")),
        };
        let base = load(background, WIDTH as u32, HEIGHT as u32)?;
        Ok(Self::from_frames(
            Arc::new(base.rgba8.as_slice().to_vec()),
            art,
        ))
    }

    fn from_frames(base: Frame, art: Art) -> Self {
        Self {
            base,
            previous: None,
            art,
            phase: Phase::In,
            elapsed: 0,
            held: false,
        }
    }

    /// Only the day display snapshots the previous front; both eyes clear it.
    pub(crate) fn with_front(mut self, front: Frame) -> Result<Self, String> {
        if matches!(self.art, Art::Day { .. }) {
            if front.len() != WIDTH * HEIGHT * 4 {
                return Err("E1 day display requires an 800x600 front".into());
            }
            self.previous = Some(front);
        }
        Ok(self)
    }

    pub(crate) fn tick(
        &mut self,
        delta_ms: u32,
        input: &[RuntimeEvent],
    ) -> Result<(Option<Frame>, bool), String> {
        use Phase::*;
        for event in input {
            match event {
                RuntimeEvent::Key {
                    code: KeyCode::ControlLeft | KeyCode::ControlRight,
                    state,
                    ..
                } => {
                    self.held = *state == KeyState::Pressed;
                }
                RuntimeEvent::WindowFocused { focused: false } => self.held = false,
                _ => {}
            }
        }
        let day = matches!(self.art, Art::Day { .. });
        let (duration, next) = match self.phase {
            In if day => (500, Rule),
            In => (1000, Reveal),
            Rule => (300, Reveal),
            Reveal => (if day { 800 } else { 1000 }, Hold),
            Hold => (if day { 1700 } else { 1000 }, Out),
            Out => (if day { 800 } else { 1000 }, Exit),
            Exit => return Ok((None, true)),
        };
        self.elapsed = self.elapsed.saturating_add(delta_ms);
        // Native transitions restart the timer and consume one update even on skip.
        let end = self.elapsed >= duration || self.held || crate::movie::skip(input);
        let t = if end { duration } else { self.elapsed };
        let frame = match self.phase {
            In if end => {
                self.previous = None;
                Some(self.base.clone())
            }
            In => {
                if day && self.previous.is_none() {
                    return Err("E1 day display missing previous front".into());
                }
                Some(fade(
                    &self.base,
                    self.previous.as_deref(),
                    t * 255 / duration,
                ))
            }
            Rule | Reveal => {
                let mut out = self.base.as_ref().clone();
                self.art.draw(&mut out, self.phase, t);
                let frame = Arc::new(out);
                if end {
                    self.base = frame.clone();
                }
                Some(frame)
            }
            Hold => None,
            Out => Some(fade(&self.base, None, 255 - t * 255 / duration)),
            Exit => unreachable!(),
        };
        if end {
            self.elapsed = 0;
            self.phase = next;
        }
        Ok((frame, false))
    }
}

impl Art {
    fn draw(&self, out: &mut [u8], phase: Phase, t: u32) {
        let t = t as usize;
        match self {
            Art::Day { parts, .. } if matches!(phase, Phase::Rule) => {
                let w = t * 760 / 300;
                if w != 0 {
                    let opacity = if t == 300 { 255 } else { 254 };
                    stamp(out, parts, [0, 0, 760, 6], [400 - w / 2, 310, w], opacity);
                }
            }
            Art::Day { parts, date } => {
                let top = t * 80 / 800;
                let bottom = t * 44 / 800;
                stamp(out, parts, [0, 6, 210, 40], [308, 190, 210], t * 255 / 800);
                stamp(out, date, [0, 0, 760, top], [20, 310 - top, 760], 255);
                stamp(
                    out,
                    date,
                    [0, 124 - bottom, 760, bottom],
                    [20, 316, 760],
                    255,
                );
            }
            Art::Eye { words, left } => {
                let shift = t * 32 / 1000;
                let caption = t * 20 / 1000;
                let opacity = match t {
                    1000 => 254,
                    750.. => 255,
                    _ => t * 254 / 750,
                };
                if *left {
                    for y in (0..110).step_by(22) {
                        let x = if y % 44 == 0 {
                            shift as isize - 12
                        } else {
                            52 - shift as isize
                        };
                        let clip = (-x).max(0) as usize;
                        stamp(
                            out,
                            words,
                            [clip, y, 360 - clip, 22],
                            [x.max(0) as usize, 245 + y, 360 - clip],
                            opacity,
                        );
                    }
                    stamp(
                        out,
                        words,
                        [0, 110, 198, 22],
                        [36, 376 - caption, 198],
                        opacity,
                    );
                } else {
                    for x in (0..360).step_by(90) {
                        let y = if x % 180 == 0 {
                            282 - shift
                        } else {
                            218 + shift
                        };
                        stamp(out, words, [x, 0, 90, 110], [430 + x, y, 90], opacity);
                    }
                    stamp(
                        out,
                        words,
                        [0, 110, 200, 24],
                        [600 - caption, 226, 200],
                        opacity,
                    );
                }
            }
        }
    }
}

fn fade(base: &[u8], previous: Option<&Vec<u8>>, alpha: u32) -> Frame {
    let mut frame = base.to_vec();
    for (i, pixel) in frame.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        for c in 0..3 {
            let from = previous.map_or(0, |p| p[i * 4 + c]);
            pixel[c] = (((u32::from(pixel[c]) * alpha) >> 8)
                + ((u32::from(from) * (255 - alpha)) >> 8)) as u8;
        }
    }
    Arc::new(frame)
}

fn stamp(
    out: &mut [u8],
    image: &TextureFrame,
    [sx, sy, sw, h]: [usize; 4],
    [x, y, w]: [usize; 3],
    opacity: usize,
) {
    if opacity == 0 {
        return;
    }
    let stride = image.width as usize;
    for row in 0..h {
        let start = ((sy + row) * stride + sx) * 4;
        let src = &image.rgba8.as_slice()[start..start + sw * 4];
        let dst = ((y + row) * WIDTH + x) * 4;
        for (i, pixel) in out[dst..dst + w * 4].as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let p = &src[i * sw / w * 4..];
            let coverage = if p[3] == 255 { 256 } else { usize::from(p[3]) };
            let weight = if opacity == 255 {
                coverage
            } else {
                (coverage * opacity) >> 8
            };
            if weight == 256 {
                pixel[..3].copy_from_slice(&p[..3]);
            } else if weight != 0 {
                for c in 0..3 {
                    pixel[c] = (((usize::from(pixel[c]) * (255 - weight)) >> 8)
                        + ((usize::from(p[c]) * weight) >> 8)) as u8;
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChapterAudio {
    FadeOut(u32),
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChapterPhase {
    In,
    Title,
    Hold,
    Out,
    Exit,
}

/// E1 4E -> state 2C (49A250): backdrop crossfade, title ink fade, hold,
/// fade to black, 16 ms scrolling bands (`maku_w.bmp`) and 18-cell stretched
/// `noise.bmp` overlay, paired with looped `se054.ogg` and 800 ms fade-out.
pub(crate) struct ChapterCard {
    previous: Frame,
    base: Frame,
    title: TextureFrame,
    bands: TextureFrame,
    noise: TextureFrame,
    phase: ChapterPhase,
    elapsed: u32,
    anim_ms: u32,
    scroll: usize,
    noise_index: usize,
    held: bool,
}

impl ChapterCard {
    pub(crate) fn new(root: &Path, index: u8, previous: Frame) -> Result<Self, String> {
        if previous.len() != WIDTH * HEIGHT * 4 {
            return Err("E1 chapter card requires an 800x600 front".into());
        }
        let load = |name: &str, width, height| {
            let file = format!("system/{name}");
            image_asset(root, &file, Some((width, height))).map_err(|e| format!("E1 {file}: {e}"))
        };
        let base = load("maku_base.bmp", WIDTH as u32, HEIGHT as u32)?;
        let bands = load("maku_w.bmp", WIDTH as u32, 160)?;
        let noise = load("noise.bmp", 1200, 1800)?;
        let title_name = format!("maku_t_{index:02}.bmp");
        let title = load(&title_name, 230, 440)?;
        Ok(Self::from_frames(
            previous,
            Arc::new(base.rgba8.as_slice().to_vec()),
            title,
            bands,
            noise,
        ))
    }

    fn from_frames(
        previous: Frame,
        base: Frame,
        title: TextureFrame,
        bands: TextureFrame,
        noise: TextureFrame,
    ) -> Self {
        Self {
            previous,
            base,
            title,
            bands,
            noise,
            phase: ChapterPhase::In,
            elapsed: 0,
            anim_ms: 0,
            scroll: 0,
            noise_index: 0,
            held: false,
        }
    }

    pub(crate) fn tick(
        &mut self,
        delta_ms: u32,
        input: &[RuntimeEvent],
        skip_mode: bool,
    ) -> (Option<Frame>, Option<ChapterAudio>, bool) {
        use ChapterPhase::*;
        for event in input {
            match event {
                RuntimeEvent::Key {
                    code: KeyCode::ControlLeft | KeyCode::ControlRight,
                    state,
                    ..
                } => self.held = *state == KeyState::Pressed,
                RuntimeEvent::WindowFocused { focused: false } => self.held = false,
                _ => {}
            }
        }
        if self.phase == Exit {
            return (
                Some(Arc::new(black_frame())),
                Some(ChapterAudio::Stop),
                true,
            );
        }
        let (duration, next) = match self.phase {
            In => (800, Title),
            Title => (800, Hold),
            Hold => (2000, Out),
            Out => (800, Exit),
            Exit => unreachable!(),
        };
        self.elapsed = self.elapsed.saturating_add(delta_ms);
        let alpha = (255u32.saturating_mul(self.elapsed) / duration).min(255);
        let advance = alpha >= 255 || self.held || skip_mode || crate::movie::skip(input);
        let mut audio = None;
        let mut out = match self.phase {
            In if advance => self.base.as_ref().clone(),
            In => fade(&self.base, Some(&self.previous), alpha)
                .as_ref()
                .clone(),
            Title if advance => {
                let mut merged = self.base.as_ref().clone();
                stamp(&mut merged, &self.title, [0, 0, 230, 440], [520, 80, 230], 255);
                self.base = Arc::new(merged.clone());
                merged
            }
            Title => {
                let mut frame = self.base.as_ref().clone();
                stamp(
                    &mut frame,
                    &self.title,
                    [0, 0, 230, 440],
                    [520, 80, 230],
                    alpha as usize,
                );
                frame
            }
            Hold if advance => {
                audio = Some(ChapterAudio::FadeOut(800));
                self.base.as_ref().clone()
            }
            Hold => self.base.as_ref().clone(),
            Out if advance => {
                self.elapsed = 0;
                self.phase = Exit;
                return (Some(Arc::new(black_frame())), None, false);
            }
            Out => fade(&self.base, None, 255 - alpha).as_ref().clone(),
            Exit => unreachable!(),
        };
        let phase_now = if advance {
            self.elapsed = 0;
            self.phase = next;
            next
        } else {
            self.phase
        };
        self.anim_ms = self.anim_ms.saturating_add(delta_ms);
        if self.anim_ms >= 16 {
            self.scroll = (self.scroll + 4) % WIDTH;
            self.noise_index = (self.noise_index + 1) % 18;
            self.anim_ms = 0;
        }
        let noise_alpha = if phase_now == Out && !advance {
            (255 - alpha) as usize
        } else {
            254
        };
        let nx = 400 * (self.noise_index % 3);
        let ny = 300 * (self.noise_index / 3);
        stamp_scaled(
            &mut out,
            &self.noise,
            [nx, ny, 400, 220],
            [0, 80, WIDTH, 440],
            noise_alpha,
        );
        let right = WIDTH - self.scroll;
        stamp(
            &mut out,
            &self.bands,
            [self.scroll, 0, right, 80],
            [0, 0, right],
            255,
        );
        if self.scroll != 0 {
            stamp(
                &mut out,
                &self.bands,
                [0, 0, self.scroll, 80],
                [right, 0, self.scroll],
                255,
            );
        }
        stamp(
            &mut out,
            &self.bands,
            [self.scroll, 80, right, 80],
            [0, 520, right],
            255,
        );
        if self.scroll != 0 {
            stamp(
                &mut out,
                &self.bands,
                [0, 80, self.scroll, 80],
                [right, 520, self.scroll],
                255,
            );
        }
        (Some(Arc::new(out)), audio, false)
    }
}

fn black_frame() -> Vec<u8> {
    let mut out = vec![0u8; WIDTH * HEIGHT * 4];
    for pixel in out.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    out
}

fn stamp_scaled(
    out: &mut [u8],
    image: &TextureFrame,
    [sx, sy, sw, sh]: [usize; 4],
    [x, y, w, h]: [usize; 4],
    opacity: usize,
) {
    if opacity == 0 || sw == 0 || sh == 0 || w == 0 || h == 0 {
        return;
    }
    let stride = image.width as usize;
    let pixels = image.rgba8.as_slice();
    for row in 0..h {
        let src_row = sy + row * sh / h;
        let start = (src_row * stride + sx) * 4;
        let src = &pixels[start..start + sw * 4];
        let dst = ((y + row) * WIDTH + x) * 4;
        for (i, pixel) in out[dst..dst + w * 4].as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let p = &src[i * sw / w * 4..];
            let coverage = if p[3] == 255 { 256 } else { usize::from(p[3]) };
            let weight = if opacity == 255 {
                coverage
            } else {
                (coverage * opacity) >> 8
            };
            if weight == 256 {
                pixel[..3].copy_from_slice(&p[..3]);
            } else if weight != 0 {
                for c in 0..3 {
                    pixel[c] = (((usize::from(pixel[c]) * (255 - weight)) >> 8)
                        + ((usize::from(p[c]) * weight) >> 8)) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32) -> TextureFrame {
        TextureFrame::from_vec(w, h, vec![255; (w * h * 4) as usize]).unwrap()
    }

    fn red(frame: &[u8], x: usize, y: usize) -> u8 {
        frame[(y * WIDTH + x) * 4]
    }

    #[test]
    fn day_rule_and_split_reveal_use_separate_clocks() {
        let mut card = Cards::from_frames(
            Arc::new(vec![0; WIDTH * HEIGHT * 4]),
            Art::Day {
                parts: solid(760, 46),
                date: solid(760, 124),
            },
        )
        .with_front(Arc::new(vec![255; WIDTH * HEIGHT * 4]))
        .unwrap();
        let frame = card.tick(250, &[]).unwrap().0.unwrap();
        assert_eq!(red(&frame, 0, 0), 127);
        card.tick(250, &[]).unwrap();
        let frame = card.tick(150, &[]).unwrap().0.unwrap();
        assert_eq!(red(&frame, 209, 310), 0);
        assert!(red(&frame, 210, 310) > 0);
        card.tick(150, &[]).unwrap();
        let frame = card.tick(400, &[]).unwrap().0.unwrap();
        for (y, expected) in [(269, 0), (270, 255), (315, 255), (337, 255), (338, 0)] {
            assert_eq!(red(&frame, 20, y), expected);
        }
        card.tick(400, &[]).unwrap();
        card.tick(1700, &[]).unwrap();
        let frame = card.tick(800, &[]).unwrap().0.unwrap();
        assert_eq!(red(&frame, 20, 310), 0);
        assert!(card.tick(0, &[]).unwrap().1);
    }

    #[test]
    fn eye_stripes_move_in_opposite_directions_and_clip_at_left_edge() {
        for left in [true, false] {
            let mut card = Cards::from_frames(
                Arc::new(vec![0; WIDTH * HEIGHT * 4]),
                Art::Eye {
                    words: solid(362, 140),
                    left,
                },
            );
            card.tick(1000, &[]).unwrap();
            let frame = card.tick(250, &[]).unwrap().0.unwrap();
            if left {
                assert!(red(&frame, 0, 245) > 0);
                assert_eq!(red(&frame, 43, 267), 0);
                assert!(red(&frame, 44, 267) > 0);
            } else {
                assert_eq!(red(&frame, 430, 273), 0);
                assert!(red(&frame, 520, 226) > 0);
                assert!(red(&frame, 595, 226) > 0);
            }
            card.tick(750, &[]).unwrap();
            card.tick(1000, &[]).unwrap();
            card.tick(1000, &[]).unwrap();
            assert!(card.tick(0, &[]).unwrap().1);
        }
    }

    #[test]
    fn chapter_card_49a250_phases_noise_bands_and_audio_fade() {
        let mut prev = vec![0u8; WIDTH * HEIGHT * 4];
        for px in prev.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[200, 0, 0, 255]);
        }
        let mut base = vec![0u8; WIDTH * HEIGHT * 4];
        for px in base.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[240, 240, 240, 255]);
        }
        // Black ink with full alpha in maku_t, semi-transparent noise, opaque band.
        let mut title_px = vec![0u8; 230 * 440 * 4];
        for px in title_px.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        let title = TextureFrame::from_vec(230, 440, title_px).unwrap();
        let mut band_px = vec![0u8; WIDTH * 160 * 4];
        for px in band_px.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[10, 20, 30, 255]);
        }
        let bands = TextureFrame::from_vec(WIDTH as u32, 160, band_px).unwrap();
        let mut noise_px = vec![0u8; 1200 * 1800 * 4];
        for px in noise_px.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[0, 128, 0, 32]);
        }
        let noise = TextureFrame::from_vec(1200, 1800, noise_px).unwrap();
        let mut card = ChapterCard::from_frames(Arc::new(prev), Arc::new(base), title, bands, noise);
        // Phase 0 (In): 400ms crossfade + scrolling top/bottom bands.
        let (frame, audio, done) = card.tick(400, &[], false);
        assert!(!done && audio.is_none());
        let frame = frame.unwrap();
        assert_eq!(&frame[0..3], &[10, 20, 30]); // top band
        assert_eq!(&frame[(520 * WIDTH) * 4..(520 * WIDTH) * 4 + 3], &[10, 20, 30]); // bottom band
        assert_eq!(card.scroll, 4);
        assert_eq!(card.noise_index, 1);
        // Complete In (800ms total), enter Title.
        let (_, audio, done) = card.tick(400, &[], false);
        assert!(!done && audio.is_none() && card.phase == ChapterPhase::Title);
        // Complete Title via click (advances one phase only -> Hold).
        let click = [RuntimeEvent::PointerButton {
            button: shinki_emu_sdk::runtime::PointerButton::Primary,
            state: KeyState::Pressed,
        }];
        let (frame, audio, done) = card.tick(16, &click, false);
        assert!(!done && audio.is_none() && card.phase == ChapterPhase::Hold);
        // Black calligraphy ink committed at (520, 80) darkens base markedly.
        let ink = frame.unwrap();
        assert!(red(&ink, 520, 80) < 40);
        // Complete Hold (2000ms) -> triggers 800ms SE fade-out and enters Out.
        let (_, audio, done) = card.tick(2000, &[], false);
        assert!(!done && audio == Some(ChapterAudio::FadeOut(800)) && card.phase == ChapterPhase::Out);
        // Mid Out (400ms) -> dims toward black.
        let (mid, audio, done) = card.tick(400, &[], false);
        assert!(!done && audio.is_none());
        assert!(red(&mid.unwrap(), 100, 200) < 150);
        // End Out (400ms) -> Exit; final tick emits Stop + black frame + done.
        let (_, audio, done) = card.tick(400, &[], false);
        assert!(!done && audio.is_none() && card.phase == ChapterPhase::Exit);
        let (end_frame, audio, done) = card.tick(0, &[], false);
        assert!(done && audio == Some(ChapterAudio::Stop));
        assert_eq!(&end_frame.unwrap()[0..4], &[0, 0, 0, 255]);
    }
}
