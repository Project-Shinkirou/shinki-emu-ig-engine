//! E2 47 → state 28 (465e60). The caller supplies the displayed frame, not
//! the pending script layers, and keeps the last white frame on return.
use crate::{Archive, render::surface};
use roukaku_media_core::TextureFrame;
use std::{path::Path, sync::Arc};

type Frame = Arc<Vec<u8>>;
const WIDTH: usize = 800;
const BYTES: usize = WIDTH * 600 * 4;

#[derive(Clone, Copy)]
struct Label(usize, usize, u32, u32);

// Destination and source crop at 43bf11. The sixth pair is cropped from
// larger bitmaps, unlike the five main chapters.
const LABELS: [[Label; 2]; 6] = [
    [Label(497, 34, 292, 59), Label(632, 103, 158, 30)],
    [Label(497, 34, 292, 59), Label(632, 103, 158, 30)],
    [Label(497, 34, 292, 59), Label(646, 99, 146, 41)],
    [Label(497, 34, 294, 59), Label(651, 103, 139, 31)],
    [Label(564, 34, 225, 60), Label(611, 103, 178, 37)],
    [Label(538, 47, 252, 46), Label(282, 103, 510, 53)],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    In,
    Line,
    Pause,
    Letters,
    Hold,
    Out,
    Exit,
}

#[derive(Default)]
struct Clock {
    phase: Phase,
    ms: u32,
}

impl Clock {
    // One dispatch per pump, resetting the native timer at each boundary.
    fn step(&mut self, delta: u32, advance: bool) -> (Phase, u16, usize) {
        use Phase::*;
        let phase = self.phase;
        let (duration, next) = match phase {
            In => (1000, Line),
            Line => (300, Pause),
            Pause => (801, Letters), // 466a33: strictly greater than 800
            Letters => (800, Hold),
            Hold => (3000, Out),
            Out => (1000, Exit),
            Exit => return (Exit, 0, 0),
        };
        self.ms = self.ms.saturating_add(delta);
        if advance || self.ms >= duration {
            self.phase = next;
            self.ms = 0;
            return (phase, 255, 206);
        }
        let x = if phase == Line {
            326 - (self.ms * 120 / 300) as usize
        } else {
            0
        };
        (phase, (self.ms * 255 / duration) as u16, x)
    }
}

pub(crate) struct Chapter {
    clock: Clock,
    backdrop: Option<Frame>,
    base: Frame,
    line: TextureFrame,
    labels: [(Label, TextureFrame); 2],
    previous: Option<(Phase, u16, usize)>,
}

impl Chapter {
    pub(crate) fn new(root: &Path, one_based: u8) -> Result<Self, String> {
        let &[first, second] = LABELS
            .get(usize::from(one_based.wrapping_sub(1)))
            .ok_or_else(|| format!("E2 invalid chapter {one_based}"))?;
        let mut archive =
            Archive::open_images(root, "system.dat").map_err(|e| format!("E2 chapter: {e}"))?;
        let mut load = |part: &str, w, h| {
            let name = format!("maku{one_based:02}_{part}.bmp");
            archive
                .entry(name.as_bytes())
                .and_then(|input| surface(input, w, h, false))
                .map_err(|e| format!("E2 system.dat/{name}: {e}"))
        };
        let base = load("base", 800, 600)?;
        let line = load("line", 594, 3)?;
        let (w1, h1, w2, h2) = if one_based == 6 {
            (432, 44, 550, 57)
        } else {
            (first.2, first.3, second.2, second.3)
        };
        Ok(Self {
            clock: Clock::default(),
            backdrop: None,
            base: Arc::new(base.rgba8.as_slice().to_vec()),
            line,
            labels: [
                (first, load("moji01", w1, h1)?),
                (second, load("moji02", w2, h2)?),
            ],
            previous: None,
        })
    }

    pub(crate) fn with_backdrop(mut self, frame: Frame) -> Result<Self, String> {
        if frame.len() != BYTES {
            return Err("E2 chapter requires an 800x600 RGBA backdrop".into());
        }
        self.backdrop = Some(frame);
        Ok(self)
    }

    pub(crate) fn tick(
        &mut self,
        elapsed_ms: u32,
        advance: bool,
    ) -> Result<(Option<Frame>, bool), String> {
        use Phase::*;
        let key @ (phase, alpha, x) = self.clock.step(elapsed_ms, advance);
        if phase == Exit {
            return Ok((None, true));
        }
        if matches!(phase, Pause | Hold) || alpha == 0 || self.previous == Some(key) {
            return Ok((None, false));
        }
        self.previous = Some(key);
        let frame = match phase {
            In if alpha == 255 => {
                self.backdrop = None;
                self.base.clone()
            }
            In => {
                let old = self
                    .backdrop
                    .as_ref()
                    .ok_or("missing E2 chapter backdrop")?;
                let mut out = old.as_ref().clone();
                for (dst, src) in out
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(self.base.as_chunks::<4>().0)
                {
                    blend(dst, src, alpha, 255);
                }
                Arc::new(out)
            }
            Line | Letters => {
                // Commit only completed overlays into the next phase's source.
                let mut transient;
                let frame = if alpha == 255 {
                    &mut self.base
                } else {
                    transient = self.base.clone();
                    &mut transient
                };
                let dst = Arc::make_mut(frame);
                if phase == Line {
                    overlay(dst, &self.line, Label(x, 96, 594, 3), alpha);
                } else {
                    for (area, texture) in &self.labels {
                        overlay(dst, texture, *area, alpha);
                    }
                }
                Arc::clone(frame)
            }
            Out if alpha == 255 => Arc::new(vec![255; BYTES]),
            Out => {
                let mut out = self.base.as_ref().clone();
                for dst in out.as_chunks_mut::<4>().0 {
                    blend(dst, &[255; 4], alpha, 255);
                }
                Arc::new(out)
            }
            Pause | Hold | Exit => unreachable!(),
        };
        Ok((Some(frame), false))
    }
}

// MMX 40ed65 / 40f461: paddusb then psrlw 8 discards each product's
// low byte separately. The coverage-only blit (40f043) uses a 256 sum.
fn blend(dst: &mut [u8], src: &[u8], weight: u16, sum: u16) {
    for c in 0..3 {
        dst[c] = (((u16::from(dst[c]) * (sum - weight)) >> 8) + ((u16::from(src[c]) * weight) >> 8))
            as u8;
    }
}

fn overlay(dst: &mut [u8], src: &TextureFrame, Label(x, y, w, h): Label, alpha: u16) {
    let bytes = (w.min(src.width) as usize).min(WIDTH - x) * 4;
    for (row, pixels) in src
        .rgba8
        .as_slice()
        .chunks_exact(src.width as usize * 4)
        .take(h as usize)
        .enumerate()
    {
        let offset = ((y + row) * WIDTH + x) * 4;
        for (out, pixel) in dst[offset..offset + bytes]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pixels.as_chunks::<4>().0)
        {
            let coverage = u16::from(pixel[3]);
            let coverage = coverage + u16::from(coverage == 255);
            if alpha == 255 {
                blend(out, pixel, coverage, 256);
            } else {
                blend(out, pixel, (coverage * alpha) >> 8, 255);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_tick_and_skip_complete_only_one_phase() {
        use Phase::*;
        let mut clock = Clock::default();
        assert_eq!(clock.step(u32::MAX, true).0, In);
        assert_eq!(clock.step(150, false), (Line, 127, 266));
        assert_eq!(clock.step(150, false), (Line, 255, 206));
        clock.step(800, false);
        assert_eq!(clock.phase, Pause);
        clock.step(1, false);
        assert_eq!(clock.step(0, true).0, Letters);
        assert_eq!(clock.step(2999, false).0, Hold);
        assert_eq!(clock.step(1, false).0, Hold);
        assert_eq!(clock.step(1000, false).0, Out);
        assert_eq!(clock.step(0, false).0, Exit);
    }

    #[test]
    fn clipping_respects_source_pitch_and_opaque_endpoint() {
        let mut dst = vec![255; WIDTH * 8];
        let src = TextureFrame::from_vec(
            2,
            2,
            vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 0, 0, 0, 0, 0],
        )
        .unwrap();
        overlay(&mut dst, &src, Label(799, 0, 2, 3), 255);
        assert_eq!(&dst[3196..3204], &[1, 2, 3, 255, 255, 255, 255, 255]);
        assert_eq!(&dst[6396..], &[255; 4]);
    }

    #[test]
    fn fade_discards_carries_between_product_bytes() {
        let mut pixel = [255, 0, 3, 255];
        blend(&mut pixel, &[255, 255, 3, 255], 128, 255);
        assert_eq!(pixel, [253, 127, 2, 255]);
    }
}
