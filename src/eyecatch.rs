//! E2 opcode 2E, native state 13h (460e60).
use crate::{Archive, render::surface};
use roukaku_media_core::TextureFrame;
use std::{path::Path, sync::Arc};

type Frame = Arc<Vec<u8>>;
const WIDTH: usize = 800;
const HEIGHT: usize = 600;
const X: [usize; 5] = [431, 498, 565, 627, 709];

#[derive(Clone, Copy)]
enum Phase {
    In,
    Letters,
    Caption,
    Hold,
    Out,
    Exit,
}

pub(crate) struct EyeCatch {
    base: Frame,
    words: TextureFrame,
    previous: Option<Frame>,
    phase: Phase,
    elapsed: u32,
    starts: [Option<u32>; 5],
    letters: [u8; 5],
    opacity: u8,
}

impl EyeCatch {
    pub(crate) fn new(root: &Path, variant: u8) -> Result<Self, String> {
        let mut archive = Archive::open_images(root, "system.dat")
            .map_err(|e| format!("E2 eyecatch system.dat: {e}"))?;
        let mut load = |name: &str, width, height| {
            archive
                .entry(name.as_bytes())
                .and_then(|input| surface(input, width, height, false))
                .map_err(|e| format!("E2 eyecatch system.dat/{name}: {e}"))
        };
        let (base, words) = if variant == 1 {
            ("eye_base_02.bmp", "eye_word_02.bmp")
        } else {
            ("eye_base.bmp", "eye_word.bmp")
        };
        let base = load(base, WIDTH as u32, HEIGHT as u32)?;
        Ok(Self::from_frames(
            Arc::new(base.rgba8.as_slice().to_vec()),
            load(words, 490, 168)?,
        ))
    }

    fn from_frames(base: Frame, words: TextureFrame) -> Self {
        Self {
            base,
            words,
            previous: None,
            phase: Phase::In,
            elapsed: 0,
            starts: [None; 5],
            letters: [0; 5],
            opacity: 0,
        }
    }

    /// Transfer 27h reads the script's previous front surface during fade-in.
    pub(crate) fn with_front(mut self, front: Frame) -> Result<Self, String> {
        if front.len() != WIDTH * HEIGHT * 4 {
            return Err("E2 eyecatch requires an 800x600 RGBA front surface".into());
        }
        self.previous = Some(front);
        Ok(self)
    }

    /// One native update per call. A click finishes only the current phase.
    pub(crate) fn tick(
        &mut self,
        elapsed_ms: u32,
        advance: bool,
    ) -> Result<(Option<Frame>, bool), String> {
        use Phase::*;
        let (duration, next) = match self.phase {
            In => (1000, Letters),
            Letters => (1200, Caption),
            Caption => (250, Hold),
            Hold => (1500, Out),
            Out => (1500, Exit),
            Exit => return Ok((None, true)),
        };
        self.elapsed = self.elapsed.saturating_add(elapsed_ms);
        if advance || self.elapsed >= duration {
            let frame = match self.phase {
                In => {
                    self.previous = None;
                    Some(self.base.clone())
                }
                Letters => {
                    if self.letters != [255; 5] {
                        let frame = Arc::make_mut(&mut self.base);
                        draw_letters(frame, &self.words, [255; 5]);
                        Some(self.base.clone())
                    } else {
                        None
                    }
                }
                Caption => {
                    let frame = Arc::make_mut(&mut self.base);
                    caption(frame, &self.words, 254);
                    Some(self.base.clone())
                }
                Hold => None,
                Out => {
                    let mut black = vec![0; WIDTH * HEIGHT * 4];
                    black[3..].iter_mut().step_by(4).for_each(|a| *a = 255);
                    Some(Arc::new(black))
                }
                Exit => unreachable!(),
            };
            self.phase = next;
            self.elapsed = 0;
            self.opacity = 0;
            return Ok((frame, false));
        }
        if matches!(self.phase, Hold) {
            return Ok((None, false));
        }
        if matches!(self.phase, Letters) {
            let values = self.letter_progress();
            if values == self.letters {
                return Ok((None, false));
            }
            self.letters = values;
            if values == [255; 5] {
                let frame = Arc::make_mut(&mut self.base);
                draw_letters(frame, &self.words, values);
                return Ok((Some(self.base.clone()), false));
            }
            let mut frame = self.base.as_ref().clone();
            draw_letters(&mut frame, &self.words, values);
            return Ok((Some(Arc::new(frame)), false));
        }
        let max = if matches!(self.phase, Caption) {
            254
        } else {
            255
        };
        let opacity = (self.elapsed * max / duration) as u8;
        if opacity == self.opacity {
            return Ok((None, false));
        }
        self.opacity = opacity;
        let frame = match self.phase {
            Caption => {
                let mut frame = self.base.as_ref().clone();
                caption(&mut frame, &self.words, opacity);
                frame
            }
            In => fade(
                &self.base,
                self.previous.as_deref().map(Vec::as_slice),
                opacity,
            ),
            Out => fade(&self.base, None, 255 - opacity),
            _ => unreachable!(),
        };
        Ok((Some(Arc::new(frame)), false))
    }

    fn letter_progress(&mut self) -> [u8; 5] {
        // 461004 clears all timestamps, then enables letter zero without
        // stamping it. Its clock is already saturated on entry to state 2.
        let mut values = [0; 5];
        values[0] = 255;
        for i in 1..5 {
            if values[i - 1] < 96 {
                break;
            }
            let start = *self.starts[i].get_or_insert(self.elapsed);
            values[i] = (((self.elapsed - start) * 255 / 450).min(255)) as u8;
        }
        values
    }
}

// 40ed65 and 40f461 add the product bytes with saturation before
// shifting. The low bytes never carry into the output channel.
fn blend(dst: &mut [u8], src: &[u8], weight: u16) {
    for c in 0..3 {
        dst[c] = (((u16::from(dst[c]) * (255 - weight)) >> 8)
            + ((u16::from(src[c]) * weight) >> 8)) as u8;
    }
}

fn fade(base: &[u8], front: Option<&[u8]>, alpha: u8) -> Vec<u8> {
    let mut out = base.to_vec();
    if let Some(front) = front {
        for (dst, src) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(front.as_chunks::<4>().0)
        {
            blend(dst, src, u16::from(255 - alpha));
        }
    } else {
        for pixel in out.as_chunks_mut::<4>().0 {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * u16::from(alpha)) >> 8) as u8;
            }
        }
    }
    out
}

fn draw_letters(frame: &mut [u8], words: &TextureFrame, values: [u8; 5]) {
    for (i, value) in values.into_iter().enumerate() {
        if value > 1 {
            let y = 415 + ((usize::from(value) * 13) >> 8);
            stamp(frame, words, [98 * i, 0, 98, 134], [X[i], y], value - 1);
        }
    }
}

fn caption(frame: &mut [u8], words: &TextureFrame, alpha: u8) {
    stamp(frame, words, [0, 134, 350, 34], [432, 552], alpha);
}

fn stamp(
    frame: &mut [u8],
    words: &TextureFrame,
    [sx, sy, w, h]: [usize; 4],
    [x, y]: [usize; 2],
    alpha: u8,
) {
    let bytes = w.min(WIDTH - x) * 4;
    for row in 0..h {
        let src = ((sy + row) * 490 + sx) * 4;
        let dst = ((y + row) * WIDTH + x) * 4;
        let pixels = words.rgba8.as_slice()[src..src + bytes].as_chunks::<4>().0;
        for (dst, src) in frame[dst..dst + bytes]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pixels)
        {
            // The last entry of the native coverage table uses 256, not 255.
            let coverage = if src[3] == 255 {
                256
            } else {
                u16::from(src[3])
            };
            blend(dst, src, (coverage * u16::from(alpha)) >> 8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene() -> EyeCatch {
        let mut words = vec![0; 490 * 168 * 4];
        let last = (4 * 98 + 90) * 4;
        words[last..last + 4].copy_from_slice(&[255, 0, 0, 255]);
        let caption = 134 * 490 * 4;
        words[caption..caption + 4].copy_from_slice(&[0, 255, 0, 128]);
        EyeCatch::from_frames(
            Arc::new(vec![255; WIDTH * HEIGHT * 4]),
            TextureFrame::from_vec(490, 168, words).unwrap(),
        )
    }

    #[test]
    fn clips_last_letter_and_stamps_caption_once() {
        let mut scene = scene();
        scene.tick(1000, false).unwrap();
        let frame = scene.tick(1200, false).unwrap().0.unwrap();
        let last = (427 * WIDTH + 799) * 4;
        assert_eq!(
            &frame[last..last + 8],
            &[253, 0, 0, 255, 255, 255, 255, 255]
        );
        let frame = scene.tick(250, false).unwrap().0.unwrap();
        let at = (552 * WIDTH + 432) * 4;
        assert_eq!(&frame[at..at + 4], &[127, 253, 127, 255]);
        assert_eq!(scene.tick(1499, false).unwrap(), (None, false));
        assert_eq!(scene.tick(1, false).unwrap(), (None, false));
        let (frame, done) = scene.tick(1500, false).unwrap();
        assert!(!done);
        assert!(frame.unwrap().as_chunks::<4>().0.iter().all(|&p| p == [0, 0, 0, 255]));
        assert_eq!(scene.tick(0, false).unwrap(), (None, true));
    }

    #[test]
    fn click_finishes_one_phase_and_letters_start_at_threshold() {
        let mut scene = scene();
        scene.tick(0, true).unwrap();
        scene.tick(0, false).unwrap();
        scene.tick(169, false).unwrap();
        assert_eq!(scene.letters, [255, 95, 0, 0, 0]);
        scene.tick(1, false).unwrap();
        scene.tick(450, false).unwrap();
        assert_eq!(scene.letters, [255, 255, 255, 0, 0]);
        assert!(scene.tick(u32::MAX, false).unwrap().0.is_some());
        assert!(scene.tick(0, true).unwrap().0.is_some());
        assert_eq!(scene.tick(0, true).unwrap(), (None, false));
    }

    #[test]
    fn fade_preserves_opaque_alpha_and_truncates_products_independently() {
        assert_eq!(
            fade(&[255, 0, 5, 255], Some(&[0, 255, 5, 255]), 127),
            [126, 127, 4, 255]
        );
    }
}
