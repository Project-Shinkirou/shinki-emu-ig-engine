//! E2 03, state 1A (461ed0). The session owns the one-shot BGM and the
//! completion flag; the final black frame is also presented on early exit.
use crate::{Archive, render::surface};
use roukaku_media_core::TextureFrame;
use std::{path::Path, sync::Arc};

type Frame = Arc<Vec<u8>>;
const WIDTH: usize = 800;
const PAN_MS: u32 = 4500;

#[derive(Clone, Copy)]
struct Asset(&'static str, u32, u32);

impl Asset {
    fn load(self, archive: &mut Archive) -> Result<TextureFrame, String> {
        let Self(name, w, h) = self;
        archive
            .entry(name.as_bytes())
            .and_then(|input| surface(input, w, h, false))
            .map_err(|e| format!("E2 bmp.dat/{name}: {e}"))
    }
}

// 4620ef–462338, in surface slot order. Captions are separate 24-bit
// bitmaps, not part of the scrolling photographs or their 32-bit borders.
const CAPTIONS: [(Asset, usize, usize); 8] = [
    (Asset("pro0001.bmp", 190, 24), 310, 286),
    (Asset("pro0002.bmp", 232, 40), 294, 270),
    (Asset("pro0004.bmp", 128, 70), 212, 270),
    (Asset("pro0006.bmp", 126, 58), 470, 272),
    (Asset("pro0008.bmp", 130, 96), 60, 234),
    (Asset("pro0010.bmp", 170, 64), 590, 250),
    (Asset("pro0012.bmp", 192, 78), 316, 440),
    (Asset("pro0013.bmp", 206, 66), 308, 274),
];
const PHOTOS: [Asset; 5] = [
    Asset("f003a.bmp", 1200, 530),
    Asset("f003b.bmp", 707, 1012),
    Asset("f003c.bmp", 800, 600),
    Asset("f003d.bmp", 800, 600),
    Asset("f003e.bmp", 684, 771),
];
const BORDERS: [Asset; 3] = [
    Asset("pro0003a.bmp", 242, 542),
    Asset("pro0007a.bmp", 542, 242),
    Asset("pro0011a.bmp", 696, 313),
];
const POSITIONS: [(usize, usize); 5] = [(518, 28), (44, 28), (244, 156), (19, 156), (49, 50)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Draw {
    Black,
    Caption(usize, u16),
    Panel {
        index: usize,
        crop: (usize, usize),
        photo: u16,
        border: u16,
        caption: u16,
        border_first: bool,
    },
}

// States 7–21 each restart their own timer. Keep the two diagonal axes
// independent of opacity: advancing a pixel need not advance the fade.
fn panel(state: u8, ms: u32) -> Draw {
    let index = usize::from((state - 7) / 3);
    let part = usize::from((state - 7) % 3);
    let distance = |step: usize| part * step + ms as usize * step / PAN_MS as usize;
    let crop = match index {
        0 => (distance(323), 0),
        1 => (477 - distance(159), 482 - distance(159)),
        2 => (distance(90), 370 - distance(123)),
        3 => (distance(90), distance(123)),
        4 => (0, 470 - distance(123)),
        _ => unreachable!(),
    };
    let a = (ms * 255 / PAN_MS) as u16;
    // 4633f0/46346c use 254 for both second-panel fades; other panels
    // subtract one only for the variable-alpha border blit.
    let out = if index == 1 { 254 } else { 255 } - a;
    let (photo, border, caption) = match part {
        0 => (a, a.saturating_sub(1), 0),
        1 => (255, 256, a),
        _ => (out, 254 - a, out),
    };
    Draw::Panel {
        index,
        crop,
        photo,
        border,
        caption,
        border_first: matches!(state, 10 | 11),
    }
}

#[derive(Default)]
struct Clock {
    state: u8,
    ms: u32,
}

impl Clock {
    fn step(&mut self, delta: u32, advance: bool) -> Option<Draw> {
        if advance {
            self.state = 25;
        }
        let state = self.state;
        let duration = match state {
            0 => 0,
            2 | 5 => 500,
            1 | 3 | 4 | 6 | 22 => 1000,
            7..=21 => PAN_MS,
            23 | 24 => 3000,
            25 => return Some(Draw::Black),
            _ => unreachable!(),
        };
        self.ms = self.ms.saturating_add(delta);
        if self.ms >= duration {
            self.ms = 0;
            self.state += 1;
            return match state {
                0 | 9 | 12 | 15 | 18 | 21 => Some(Draw::Black),
                // 46464b–4646d3 explicitly draws the endpoint at y=347.
                19 => Some(panel(20, 0)),
                _ => None,
            };
        }
        if (7..=21).contains(&state) {
            return Some(panel(state, self.ms));
        }
        let index = match state {
            1..=3 => 0,
            4..=6 => 1,
            _ => 7,
        };
        let a = (self.ms * 255 / duration) as u16;
        let weight = match state {
            1 | 4 | 22 => a,
            2 | 5 => 256, // direct copy, unlike the closing hold
            23 => 255,
            _ => 255 - a,
        };
        Some(Draw::Caption(index, weight))
    }
}

pub(crate) struct Prologue {
    clock: Clock,
    archive: Archive,
    captions: Vec<TextureFrame>,
    photo: TextureFrame,
    border: TextureFrame,
    previous: Option<Draw>,
}

impl Prologue {
    pub(crate) fn new(root: &Path) -> Result<Self, String> {
        let mut archive =
            Archive::open_images(root, "bmp.dat").map_err(|e| format!("E2 prologue: {e}"))?;
        let photo = PHOTOS[0].load(&mut archive)?;
        let border = BORDERS[0].load(&mut archive)?;
        let captions = CAPTIONS
            .iter()
            .map(|(asset, _, _)| asset.load(&mut archive))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            clock: Clock::default(),
            archive,
            captions,
            photo,
            border,
            previous: None,
        })
    }

    pub(crate) fn tick(
        &mut self,
        delta_ms: u32,
        advance: bool,
    ) -> Result<(Option<Frame>, bool), String> {
        let old = self.clock.state;
        let draw = self.clock.step(delta_ms, advance);
        let state = self.clock.state;
        let done = state == 25 && draw.is_some();
        if old != state && matches!(state, 10 | 13 | 16 | 19) {
            self.photo = PHOTOS[usize::from((state - 7) / 3)].load(&mut self.archive)?;
            if matches!(state, 13 | 19) {
                self.border = BORDERS[if state == 13 { 1 } else { 2 }].load(&mut self.archive)?;
            }
        }
        let Some(draw) = draw else {
            return Ok((None, false));
        };
        if self.previous == Some(draw) && !done {
            return Ok((None, false));
        }
        self.previous = Some(draw);
        let mut frame = vec![0; WIDTH * 600 * 4];
        for pixel in frame.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        let label = match draw {
            Draw::Black => None,
            Draw::Caption(index, weight) => Some((index, weight)),
            Draw::Panel {
                index,
                crop,
                photo,
                border,
                caption,
                border_first,
            } => {
                let (x, y) = POSITIONS[index];
                let w = self.border.width as usize;
                let h = self.border.height as usize;
                let edge = |dst: &mut [u8]| {
                    blit(dst, &self.border, (x, y), (0, 0), (w, h), border);
                };
                if border_first {
                    edge(&mut frame);
                }
                blit(
                    &mut frame,
                    &self.photo,
                    (x + 6, y + 6),
                    crop,
                    (w - 12, h - 12),
                    photo,
                );
                if !border_first {
                    edge(&mut frame);
                }
                Some((index + 2, caption))
            }
        };
        if let Some((index, weight)) = label.filter(|&(_, weight)| weight != 0) {
            let (Asset(_, w, h), x, y) = CAPTIONS[index];
            blit(
                &mut frame,
                &self.captions[index],
                (x, y),
                (0, 0),
                (w as usize, h as usize),
                weight,
            );
        }
        Ok((Some(Arc::new(frame)), done))
    }
}

// 420ae0 and the +1c/+20 surface methods: the coverage-only path has
// weights summing to 256, the modulated path 255. MMX truncates each
// product separately before addition. All rectangles are native constants.
fn blit(
    dst: &mut [u8],
    src: &TextureFrame,
    (x, y): (usize, usize),
    (sx, sy): (usize, usize),
    (w, h): (usize, usize),
    opacity: u16,
) {
    if opacity == 0 {
        return;
    }
    let sum = if opacity == 256 { 256 } else { 255 };
    for row in 0..h {
        let d = ((y + row) * WIDTH + x) * 4;
        let s = ((sy + row) * src.width as usize + sx) * 4;
        let pixels = &src.rgba8.as_slice()[s..s + w * 4];
        for (out, pixel) in dst[d..d + w * 4]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pixels.as_chunks::<4>().0)
        {
            let coverage = u32::from(pixel[3]) + u32::from(pixel[3] == 255);
            let weight = ((coverage * u32::from(opacity)) >> 8) as u16;
            for c in 0..3 {
                out[c] = (((u16::from(out[c]) * (sum - weight)) >> 8)
                    + ((u16::from(pixel[c]) * weight) >> 8)) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_resets_and_skip_clears_immediately() {
        let mut clock = Clock::default();
        assert_eq!(clock.step(500, false), Some(Draw::Black));
        assert_eq!(clock.step(500, false), Some(Draw::Caption(0, 127)));
        assert_eq!(clock.step(600, false), None);
        assert_eq!(clock.step(499, false), Some(Draw::Caption(0, 256)));
        assert_eq!(clock.step(1, false), None);
        assert_eq!(clock.step(0, true), Some(Draw::Black));
        assert_eq!(clock.state, 25);
    }

    #[test]
    fn diagonal_pan_and_last_photo_endpoint() {
        assert_eq!(
            panel(14, 2250),
            Draw::Panel {
                index: 2,
                crop: (135, 186),
                photo: 255,
                border: 256,
                caption: 127,
                border_first: false,
            }
        );
        let mut clock = Clock {
            state: 19,
            ms: 4499,
        };
        assert!(matches!(
            clock.step(1, false),
            Some(Draw::Panel {
                crop: (0, 347),
                photo: 255,
                border: 256,
                caption: 0,
                ..
            })
        ));
        assert_eq!(clock.step(4500, false), None);
        assert_eq!(clock.step(4500, false), Some(Draw::Black));
        assert_eq!(clock.step(1000, false), None);
        assert_eq!(clock.step(2999, false), Some(Draw::Caption(7, 255)));
        assert_eq!(clock.step(1, false), None);
        assert_eq!(clock.step(1500, false), Some(Draw::Caption(7, 128)));
    }

    #[test]
    fn cropped_blit_preserves_alpha_and_applies_border_coverage() {
        let src = TextureFrame::from_vec(2, 1, vec![0, 0, 0, 255, 200, 80, 20, 128]).unwrap();
        let mut dst = [40, 80, 120, 255];
        blit(&mut dst, &src, (0, 0), (1, 0), (1, 1), 256);
        assert_eq!(dst, [120, 80, 70, 255]);
    }
}
