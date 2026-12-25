//! E1 03h states 1e/1f (44d440/44e400). The caller starts staffroll1/2.ogg
//! once and resumes state 2 on completion, including an unlocked early exit.
use crate::{render::image_asset, staff::Audio};
use roukaku_media_core::TextureFrame;
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{path::Path, sync::Arc};

type Frame = Arc<Vec<u8>>;
const ROW: usize = 800 * 4;
const HEIGHT: usize = 600;
const STRIP: usize = 220 * 4;
const ROLL_MS: u32 = 131_000;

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

pub(crate) struct Staff {
    base: TextureFrame,
    ink: TextureFrame,
    front: Option<Frame>,
    x: usize,
    phase: Phase,
    elapsed: u32,
    offset: usize,
    unlocked: bool,
    fast: bool,
    enter: bool,
    audio: Option<Audio>,
}

impl Staff {
    pub(crate) fn new(root: &Path, mode: u8) -> Result<Self, String> {
        let (number, x) = match mode {
            0x1e => (1, 290),
            0x1f => (2, 450),
            _ => return Err(format!("E1 invalid staff mode {mode:02x}")),
        };
        let load = |prefix: &str, w, h| {
            let name = format!("system/{prefix}0{number}.bmp");
            image_asset(root, &name, Some((w, h))).map_err(|e| format!("E1 {name}: {e}"))
        };
        Ok(Self {
            base: load("staff_base", 800, 600)?,
            ink: load("staff", 220, 5000)?,
            x,
            front: None,
            phase: Phase::Lead,
            elapsed: 0,
            offset: 0,
            unlocked: false,
            fast: false,
            enter: false,
            audio: None,
        })
    }

    pub(crate) fn with_front(mut self, front: Frame) -> Result<Self, String> {
        if front.len() != ROW * HEIGHT {
            return Err("E1 staff requires an 800x600 RGBA front".into());
        }
        self.front = Some(front);
        Ok(self)
    }

    pub(crate) fn controls(&mut self, unlocked: bool, fast: bool) {
        self.unlocked = unlocked;
        self.fast = fast;
    }

    pub(crate) fn take_audio(&mut self) -> Option<Audio> {
        self.audio.take()
    }

    fn transition(&mut self, phase: Phase) {
        self.phase = phase;
        self.elapsed = 0;
    }

    pub(crate) fn tick(
        &mut self,
        delta_ms: u32,
        input: &[RuntimeEvent],
    ) -> Result<(Option<Frame>, bool), String> {
        use Phase::*;
        if self.phase == Done {
            return Ok((None, true));
        }
        let mut primary = false;
        let mut secondary = false;
        for event in input {
            match event {
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                } => primary = true,
                RuntimeEvent::PointerButton {
                    button: PointerButton::Secondary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Escape,
                    state: KeyState::Pressed,
                    ..
                } => secondary = true,
                RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter,
                    state,
                    ..
                } => {
                    self.enter = *state == KeyState::Pressed;
                }
                RuntimeEvent::WindowFocused { focused: false } => self.enter = false,
                _ => {}
            }
        }
        self.elapsed = self.elapsed.saturating_add(delta_ms);
        // 44e290/44f250 clear the front but do not stop the music channel.
        if (self.unlocked && (primary || secondary))
            || (self.phase == Out && (primary || self.fast || self.elapsed >= 1000))
        {
            self.front = None;
            self.transition(Done);
            let mut black = vec![0; ROW * HEIGHT];
            for pixel in black.as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
            return Ok((Some(Arc::new(black)), true));
        }
        // Each native dispatch restarts its own clock; excess time is not carried.
        match self.phase {
            Lead if self.elapsed >= 1500 => self.transition(Pause),
            Pause if self.elapsed >= 500 => self.transition(In),
            In | Out => {
                let duration = if self.phase == In && self.x == 450 {
                    2000
                } else {
                    1000
                };
                if self.elapsed >= duration {
                    let frame = Arc::new(self.base.rgba8.as_slice().to_vec());
                    self.front = Some(frame.clone());
                    self.transition(Scroll);
                    return Ok((Some(frame), false));
                }
                let weight = self.elapsed * 255 / duration;
                if weight != self.elapsed.saturating_sub(delta_ms) * 255 / duration {
                    let front = self
                        .front
                        .as_deref()
                        .ok_or("E1 staff missing previous front")?;
                    let target = (self.phase == In).then(|| self.base.rgba8.as_slice());
                    return Ok((Some(fade(front, target, weight)), false));
                }
            }
            Scroll if self.elapsed >= ROLL_MS => {
                self.audio = Some(Audio::Fade);
                self.transition(Tail);
            }
            Scroll => {
                let offset = (self.elapsed * 5120 / ROLL_MS) as usize;
                if offset != self.offset {
                    self.offset = offset;
                    let front = self.front.as_mut().ok_or("E1 staff missing background")?;
                    if offset < 5040
                        && scroll(
                            Arc::make_mut(front).as_mut_slice(),
                            self.base.rgba8.as_slice(),
                            self.ink.rgba8.as_slice(),
                            self.x,
                            offset,
                        )
                    {
                        return Ok((Some(front.clone()), false));
                    }
                }
            }
            Tail if self.enter || self.elapsed >= 3500 => {
                self.audio = Some(Audio::Stop);
                self.transition(Out);
            }
            _ => {}
        }
        Ok((None, false))
    }
}

fn fade(front: &[u8], target: Option<&[u8]>, weight: u32) -> Frame {
    let mut out = front.to_vec();
    for (i, pixel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        for c in 0..3 {
            let next = target.map_or(0, |base| base[i * 4 + c]);
            pixel[c] = (((u32::from(pixel[c]) * (255 - weight)) >> 8)
                + ((u32::from(next) * weight) >> 8)) as u8;
        }
    }
    Arc::new(out)
}

// 44dc62..44ddb9: once the logo reaches the lower edge of the retained
// region, shrink both blits from below rather than clearing the full strip.
fn scroll(dst: &mut [u8], base: &[u8], ink: &[u8], x: usize, offset: usize) -> bool {
    let rows = if offset >= 4770 {
        5040usize.saturating_sub(offset)
    } else {
        HEIGHT
    };
    let width = if offset < HEIGHT { 200 * 4 } else { STRIP };
    for y in 0..rows {
        let start = y * ROW + x * 4;
        let row = &mut dst[start..start + STRIP];
        row.copy_from_slice(&base[start..start + STRIP]);
        let Some(source) = (y + offset).checked_sub(HEIGHT) else {
            continue;
        };
        if source >= 4520 {
            continue;
        }
        let strip = &ink[source * STRIP..source * STRIP + width];
        for (pixel, color) in row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(strip.as_chunks::<4>().0)
        {
            match color[3] {
                0 => continue,
                255 => pixel.copy_from_slice(color),
                alpha => {
                    let a = u16::from(alpha);
                    for i in 0..3 {
                        pixel[i] = (((u16::from(pixel[i]) * (255 - a)) >> 8)
                            + ((u16::from(color[i]) * a) >> 8))
                            as u8;
                    }
                }
            }
        }
    }
    rows != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_crops_right_edge_then_expands() {
        let base = vec![0; ROW * HEIGHT];
        let mut dst = base.clone();
        let mut ink = vec![0; STRIP * HEIGHT];
        ink[..STRIP].fill(255);
        scroll(&mut dst, &base, &ink, 450, 1);
        let start = (HEIGHT - 1) * ROW + 450 * 4;
        assert_eq!(dst[start + 199 * 4], 255);
        assert_eq!(dst[start + 200 * 4], 0);
        scroll(&mut dst, &base, &ink, 450, HEIGHT);
        assert_eq!(dst[(450 + 219) * 4], 255);
        assert_eq!(dst[start], 0);
    }

    #[test]
    fn final_logo_is_retained_until_fade() {
        let base = vec![0; ROW * HEIGHT];
        let mut dst = base.clone();
        let mut ink = vec![0; STRIP * 4520];
        ink[4440 * STRIP..4440 * STRIP + 4].fill(255);
        scroll(&mut dst, &base, &ink, 290, 4769);
        let mark = 271 * ROW + 290 * 4;
        assert_eq!(dst[mark], 255);
        scroll(&mut dst, &base, &ink, 290, 4770);
        assert_eq!(dst[mark], 255);
        assert!(!scroll(&mut dst, &base, &ink, 290, 5119));
        assert_eq!(dst[mark], 255);
        assert_eq!(fade(&dst, None, 128)[mark], 126);
    }
}
