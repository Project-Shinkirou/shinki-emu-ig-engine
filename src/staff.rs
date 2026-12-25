//! E2 state 1B (4305b0). Start ama22.ogg once on entry. The early exit
//! at 431590 clears the screen but leaves the music channel alone.
use crate::{Archive, render::surface};
use roukaku_media_core::TextureFrame;
use std::{path::Path, sync::Arc};

type Frame = Arc<Vec<u8>>;
const ROW: usize = 800 * 4;
const HEIGHT: usize = 600;
const STRIP: usize = 160 * 4;
const FONT_ROWS: usize = 1622;
const ROLL_MS: u32 = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Audio {
    Fade,
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Lead,
    Pause,
    In,
    Scroll,
    Tail,
    Out,
    Done,
}

#[derive(Default)]
struct Controls {
    unlocked: bool,
    secondary: bool,
    held: bool,
    fast: bool,
}

pub(crate) struct Staff {
    background: TextureFrame,
    font: TextureFrame,
    current: Option<Frame>,
    phase: Phase,
    elapsed: u32,
    parity: usize,
    offset: usize,
    controls: Controls,
    audio: Option<Audio>,
}

impl Staff {
    pub(crate) fn new(root: &Path) -> Result<Self, String> {
        let mut archive = Archive::open_images(root, "system.dat").map_err(|e| e.to_string())?;
        let mut load = |name: &str, w, h| {
            archive
                .entry(name.as_bytes())
                .and_then(|reader| surface(reader, w, h, false))
                .map_err(|e| format!("E2 system.dat/{name}: {e}"))
        };
        Ok(Self {
            background: load("staff_roll_bg.bmp", 800, 600)?,
            font: load("staff_roll_font.bmp", 160, FONT_ROWS as u32)?,
            current: None,
            phase: Phase::Lead,
            elapsed: 0,
            parity: 0,
            offset: 0,
            controls: Controls::default(),
            audio: None,
        })
    }

    pub(crate) fn with_backdrop(mut self, frame: Frame) -> Result<Self, String> {
        if frame.len() != ROW * HEIGHT {
            return Err("E2 staff requires an 800x600 RGBA backdrop".into());
        }
        self.current = Some(frame);
        Ok(self)
    }

    pub(crate) fn controls(&mut self, unlocked: bool, secondary: bool, held: bool, fast: bool) {
        self.controls = Controls {
            unlocked,
            secondary,
            held,
            fast,
        };
    }

    pub(crate) fn take_audio(&mut self) -> Option<Audio> {
        self.audio.take()
    }

    fn enter(&mut self, phase: Phase) {
        self.phase = phase;
        self.elapsed = 0;
    }

    pub(crate) fn tick(
        &mut self,
        delta_ms: u32,
        advance: bool,
    ) -> Result<(Option<Frame>, bool), String> {
        use Phase::*;
        if self.phase == Done {
            return Ok((None, true));
        }
        let controls = std::mem::take(&mut self.controls);
        self.elapsed = self.elapsed.saturating_add(delta_ms);
        if (controls.unlocked && (advance || controls.secondary))
            || (self.phase == Out && (advance || controls.fast || self.elapsed >= 3000))
        {
            self.current = None;
            self.enter(Done);
            let mut black = vec![0; ROW * HEIGHT];
            for pixel in black.as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
            return Ok((Some(Arc::new(black)), true));
        }
        // 43072b/43076b restart the clock independently, one dispatch per tick.
        match self.phase {
            Lead | Pause => {
                if self.phase == Lead && self.elapsed >= 1500 {
                    self.enter(Pause);
                } else if self.phase == Pause && self.elapsed >= 500 {
                    self.enter(In);
                }
            }
            In if self.elapsed >= 1000 => {
                let base = Arc::new(self.background.rgba8.as_slice().to_vec());
                self.current = Some(base.clone());
                self.enter(Scroll);
                return Ok((Some(base), false));
            }
            In => {
                let weight = (255 * self.elapsed / 1000) as u16;
                if weight != 0 {
                    let current = self.current.as_mut().ok_or("missing E2 staff backdrop")?;
                    interlace(
                        Arc::make_mut(current).as_mut_slice(),
                        self.background.rgba8.as_slice(),
                        self.parity,
                        weight,
                    );
                    self.parity ^= 1;
                    return Ok((Some(current.clone()), false));
                }
            }
            Scroll if self.elapsed >= ROLL_MS => {
                // 430e8a leaves the last drawn strip intact during the music fade.
                self.audio = Some(Audio::Fade);
                self.enter(Tail);
            }
            Scroll => {
                let offset = self.elapsed as usize * (FONT_ROWS + HEIGHT) / ROLL_MS as usize;
                if offset != self.offset {
                    self.offset = offset;
                    let current = self.current.as_mut().ok_or("missing E2 staff background")?;
                    scroll(
                        Arc::make_mut(current).as_mut_slice(),
                        self.background.rgba8.as_slice(),
                        self.font.rgba8.as_slice(),
                        offset,
                    );
                    return Ok((Some(current.clone()), false));
                }
            }
            Tail => {
                if controls.held || self.elapsed >= 3500 {
                    self.audio = Some(Audio::Stop);
                    self.enter(Out);
                }
            }
            Out => {
                let weight = 255 * self.elapsed / 3000;
                if weight != 0 && weight != 255 * self.elapsed.saturating_sub(delta_ms) / 3000 {
                    // Effect 27h (41fac0): scale the frozen source against black.
                    let mut out = self
                        .current
                        .as_deref()
                        .ok_or("missing staff frame")?
                        .clone();
                    for pixel in out.as_chunks_mut::<4>().0 {
                        for channel in &mut pixel[..3] {
                            *channel = ((u32::from(*channel) * (255 - weight)) >> 8) as u8;
                        }
                    }
                    return Ok((Some(Arc::new(out)), false));
                }
            }
            Done => unreachable!(),
        }
        Ok((None, false))
    }
}

// 41bb40 alternates scan lines, blending into the current destination.
fn interlace(dst: &mut [u8], src: &[u8], parity: usize, weight: u16) {
    for (row, next) in dst
        .as_chunks_mut::<ROW>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<ROW>().0)
        .skip(parity)
        .step_by(2)
    {
        for (old, new) in row.iter_mut().zip(next) {
            let scale = |v: u8| ((u16::from(v) * weight) >> 8) as u8;
            *old = *old - scale(*old) + scale(*new);
        }
    }
}

// 430ed3..431039: restore x=320..479 and alpha-blit the visible rows.
fn scroll(dst: &mut [u8], base: &[u8], font: &[u8], offset: usize) {
    for (y, (row, background)) in dst
        .as_chunks_mut::<ROW>()
        .0
        .iter_mut()
        .zip(base.as_chunks::<ROW>().0)
        .enumerate()
    {
        let center = 320 * 4..320 * 4 + STRIP;
        let pixels = &mut row[center.clone()];
        pixels.copy_from_slice(&background[center]);
        let Some(source) = (y + offset).checked_sub(HEIGHT) else {
            continue;
        };
        let Some(strip) = font.get(source * STRIP..(source + 1) * STRIP) else {
            continue;
        };
        for (pixel, ink) in pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(strip.as_chunks::<4>().0)
        {
            match ink[3] {
                0 => continue,
                255 => pixel.copy_from_slice(ink),
                alpha => {
                    let a = u16::from(alpha);
                    for i in 0..3 {
                        pixel[i] = (((u16::from(pixel[i]) * (255 - a)) >> 8)
                            + ((u16::from(ink[i]) * a) >> 8))
                            as u8;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transition_updates_only_selected_scanlines_and_accumulates() {
        let mut frame = vec![0; ROW * 2];
        let target = vec![200; ROW * 2];
        interlace(&mut frame, &target, 0, 128);
        interlace(&mut frame, &target, 1, 64);
        interlace(&mut frame, &target, 0, 128);
        assert_eq!((frame[0], frame[ROW]), (150, 50));
    }

    #[test]
    fn first_and_last_rows_are_clipped_and_old_ink_is_erased() {
        let mut frame = vec![0; ROW * 2];
        let base = vec![40; ROW * 2];
        let mut ink = vec![0; STRIP * 2];
        ink[..4].copy_from_slice(&[90, 80, 70, 255]);
        ink[STRIP..STRIP + 4].copy_from_slice(&[120, 60, 20, 128]);
        let x = 320 * 4;
        scroll(&mut frame, &base, &ink, HEIGHT - 1);
        assert_eq!((frame[x], frame[ROW + x]), (40, 90));
        scroll(&mut frame, &base, &ink, HEIGHT + 1);
        assert_eq!((frame[x], frame[ROW + x]), (79, 40));
        assert_eq!((frame[x - 1], frame[x + STRIP]), (0, 0));
    }
}
