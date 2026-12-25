//! E2 state 0x26 (457320). The script sets the day separately from entering the card.
use super::{BLACK, Dialect, HEIGHT, Renderer, TextureFrame, WIDTH, screen, solid};
use std::sync::Arc;

type Frame = Arc<Vec<u8>>;

// Native substates 1..=8, after the initial snapshot and before cleanup.
const DURATIONS: [u32; 8] = [500, 500, 500, 1000, 500, 1000, 1000, 1000];

struct Caption {
    blurred: TextureFrame,
    sharp: TextureFrame,
    y: u32,
}

impl Caption {
    fn load(renderer: &mut Renderer, stem: &str, suffix: &str, y: u32) -> Result<Self, String> {
        let mut load = |suffix: &str| {
            let name = format!("{stem}{suffix}.bmp");
            let frame = renderer.bitmap("system", name.as_bytes())?;
            // Native redraws only [200,600) x [200,400) between caption frames.
            if frame.width > 400 || frame.height / 2 > y - 200 || frame.height.div_ceil(2) > 400 - y
            {
                return Err(format!("E2 calendar caption outside redraw area: {name}"));
            }
            Ok(frame)
        };
        Ok(Self {
            blurred: load(suffix)?,
            sharp: load("")?,
            y,
        })
    }

    fn draw(&self, out: &mut [u8], blurred: u8, sharp: u8) {
        for (image, opacity) in [(&self.blurred, blurred), (&self.sharp, sharp)] {
            if opacity == 0 {
                continue;
            }
            let x = WIDTH / 2 - image.width / 2;
            let y = self.y - image.height / 2;
            let start = ((y * WIDTH + x) * 4) as usize;
            let stride = image.width as usize * 4;
            for (row, source) in out[start..]
                .chunks_mut(WIDTH as usize * 4)
                .zip(image.rgba8.as_slice().chunks_exact(stride))
            {
                for (dst, src) in row
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(source.as_chunks::<4>().0)
                {
                    // 40ef10 uses 256 for solid coverage. 40f230 modulates that
                    // coverage before taking the one's complement for the back.
                    let coverage = u32::from(src[3]) + u32::from(src[3] == 255);
                    let (a, b) = if opacity == 255 {
                        (coverage, 256 - coverage)
                    } else {
                        let a = (coverage * u32::from(opacity)) >> 8;
                        (a, 255 - a)
                    };
                    combine(dst, src, a, b);
                }
            }
        }
    }
}

// The MMX path adds the high bytes of two products (paddusb then psrlw),
// so a carry from their low bytes must not affect the result.
fn combine(dst: &mut [u8], src: &[u8], a: u32, b: u32) {
    for c in 0..3 {
        dst[c] = (((u32::from(src[c]) * a) >> 8) + ((u32::from(dst[c]) * b) >> 8)) as u8;
    }
    dst[3] = 255;
}

pub(crate) struct Calendar {
    phase: usize,
    elapsed: u32,
    previous: u8,
    front: TextureFrame,
    blurred: TextureFrame,
    base: TextureFrame,
    date: Caption,
    month: Caption,
    logo: Caption,
    output: Frame,
}

impl Calendar {
    pub(crate) fn new(renderer: &mut Renderer) -> Result<Self, String> {
        if renderer.dialect != Dialect::E2 || renderer.planes.transition.is_some() {
            return Err("calendar requires an idle E2 renderer".into());
        }
        let day = renderer.planes.day;
        let blurred = renderer.bitmap("system", b"day_base_b.bmp")?;
        let base = renderer.bitmap("system", b"day_base.bmp")?;
        if [&blurred, &base]
            .iter()
            .any(|image| image.width != WIDTH || image.height != HEIGHT)
        {
            return Err("invalid E2 calendar backdrop dimensions".into());
        }
        Ok(Self {
            phase: 0,
            elapsed: 0,
            previous: 0,
            front: renderer.planes.front.clone(),
            blurred,
            base,
            date: Caption::load(renderer, &format!("02{day:02}"), "b", 240)?,
            month: Caption::load(renderer, &format!("february{day:02}"), "b", 282)?,
            logo: Caption::load(renderer, "day_logo", "_b", 320)?,
            output: Arc::default(),
        })
    }

    /// One native dispatch per tick: a press completes this phase only. Each
    /// boundary resets the timer to the current clock, discarding any excess.
    pub(crate) fn tick(
        &mut self,
        elapsed_ms: u32,
        advance: bool,
    ) -> Result<(Option<Frame>, bool), String> {
        let Some(&duration) = DURATIONS.get(self.phase) else {
            return Ok((None, true));
        };
        self.elapsed = self.elapsed.saturating_add(elapsed_ms);
        let end = advance || self.elapsed >= duration;
        let p = if end {
            255
        } else {
            (255 * self.elapsed / duration) as u8
        };
        let phase = self.phase;
        if p == self.previous {
            return Ok((None, false));
        }
        self.previous = p;
        if end {
            self.phase += 1;
            self.elapsed = 0;
            self.previous = 0;
        }
        if phase == 6 {
            return Ok((None, false)); // hold the completed card
        }
        let image = match phase {
            0 if !end => &self.front,
            0 | 1 if !end || phase == 0 => &self.blurred,
            _ => &self.base,
        };
        let bytes = image.rgba8.as_slice();
        let out = Arc::get_mut(&mut self.output);
        if let Some(buffer) = out {
            buffer.clear();
            buffer.extend_from_slice(bytes);
        } else {
            self.output = Arc::new(bytes.to_vec());
        }
        let out = Arc::get_mut(&mut self.output).unwrap();
        match phase {
            0 | 1 if !end => {
                let target = if phase == 0 {
                    &self.blurred
                } else {
                    &self.base
                };
                let a = u32::from(p);
                for (dst, src) in out
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(target.rgba8.as_slice().as_chunks::<4>().0)
                {
                    combine(dst, src, a, 255 - a);
                }
            }
            2 => self.date.draw(out, p, 0),
            3 => self.date.draw(out, 255 - p, p),
            4 | 5 => {
                self.date.draw(out, 0, 255);
                let (blur, sharp) = if phase == 4 { (p, 0) } else { (255 - p, p) };
                self.month.draw(out, blur, 0);
                self.logo.draw(out, blur, 0);
                self.month.draw(out, 0, sharp);
                self.logo.draw(out, 0, sharp);
            }
            7 if end => {
                for pixel in out.as_chunks_mut::<4>().0 {
                    pixel.copy_from_slice(&BLACK);
                }
            }
            7 => {
                // 458f6d draws the date onto the base a second time before
                // flattening the other two captions for transfer 0x27.
                self.date.draw(out, 0, 255);
                self.date.draw(out, 0, 255);
                self.month.draw(out, 0, 255);
                self.logo.draw(out, 0, 255);
                for pixel in out.as_chunks_mut::<4>().0 {
                    combine(pixel, &BLACK, 0, u32::from(255 - p));
                }
            }
            _ => {}
        }
        Ok((Some(self.output.clone()), self.phase == DURATIONS.len()))
    }

    pub(crate) fn finish(self, renderer: &mut Renderer) {
        renderer.planes.front = solid(screen().width, screen().height, BLACK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card() -> Calendar {
        let caption = |y| Caption {
            blurred: solid(1, 1, [100, 0, 0, 255]),
            sharp: solid(3, 1, [0, 200, 0, 255]),
            y,
        };
        let base = solid(WIDTH, HEIGHT, [10, 20, 30, 255]);
        Calendar {
            phase: 0,
            previous: 0,
            elapsed: 0,
            front: base.clone(),
            blurred: solid(WIDTH, HEIGHT, [200, 100, 0, 255]),
            base,
            date: caption(240),
            month: caption(282),
            logo: caption(320),
            output: Arc::default(),
        }
    }

    fn pixel(frame: &[u8], x: usize, y: usize) -> &[u8] {
        let offset = 4 * (y * WIDTH as usize + x);
        &frame[offset..offset + 4]
    }

    #[test]
    fn press_completes_one_phase_without_mutating_leased_frames() {
        let mut c = card();
        assert_eq!(c.tick(0, false).unwrap(), (None, false));
        let first = c.tick(250, false).unwrap().0.unwrap();
        let blurred = c.tick(0, true).unwrap().0.unwrap();
        let base = c.tick(u32::MAX, false).unwrap().0.unwrap();
        assert_eq!(&first[..4], &[104, 59, 15, 255]);
        assert_eq!(&blurred[..4], &[200, 100, 0, 255]);
        assert_eq!(&base[..4], &[10, 20, 30, 255]);
        assert_eq!(c.tick(1, false).unwrap(), (None, false));
    }

    #[test]
    fn centered_odd_width_captions_hold_then_fade_to_black() {
        let mut c = card();
        for delta in [500, 500, 500, 1000, 500] {
            assert!(!c.tick(delta, false).unwrap().1);
        }
        let frame = c.tick(1000, false).unwrap().0.unwrap();
        for y in [240, 282, 320] {
            assert_eq!(pixel(&frame, 398, y), &[10, 20, 30, 255]);
            assert_eq!(pixel(&frame, 399, y), &[0, 200, 0, 255]);
            assert_eq!(pixel(&frame, 401, y), &[0, 200, 0, 255]);
        }
        assert_eq!(c.tick(999, false).unwrap(), (None, false));
        assert_eq!(c.tick(1, false).unwrap(), (None, false));
        let fade = c.tick(500, false).unwrap().0.unwrap();
        assert_eq!(pixel(&fade, 400, 320), &[0, 100, 0, 255]);
        let (black, done) = c.tick(500, false).unwrap();
        assert!(done);
        assert_eq!(pixel(&black.unwrap(), 400, 320), &BLACK);
        assert_eq!(c.tick(0, true).unwrap(), (None, true));
    }
}
