//! E1 4A27B0, drawn in slot order after the scene copy and before the window.
use super::*;
use system_epsilon::actor_icons::{Command as IconCommand, SLOTS};

const SHEET: &str = "system/t_icon.bmp";

#[derive(Default)]
pub(crate) struct ActorIcons {
    sheet: Option<TextureFrame>,
    slots: [Option<Icon>; SLOTS],
    draws: [[Option<Draw>; 2]; SLOTS],
}

struct Icon {
    mode: u8,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    start: u64,
    duration: u64,
    running: bool,
    frame: i32,
}

#[derive(Clone, Copy, PartialEq)]
struct Draw {
    src: RectI,
    dst: RectI,
    alpha: u8,
    angle: i32,
}

type Pair = [Option<Draw>; 2];
const EMPTY: Pair = [None, None];

fn draw(src: RectI, x: i32, y: i32, w: i32, h: i32, alpha: u8) -> Option<Draw> {
    (alpha != 0 && w > 0 && h > 0).then(|| Draw {
        src,
        dst: RectI::new(x, y, w as u32, h as u32),
        alpha,
        angle: 0,
    })
}

fn tile(x: i32, y: i32, side: u32) -> RectI {
    RectI::new(x, y, side, side)
}

impl Icon {
    fn sample(&mut self, now: u64, actor: (i16, u8)) -> Pair {
        let (x, y) = (self.x, self.y);
        let elapsed = now.saturating_sub(self.start);
        let scale = |n: u64| (elapsed.saturating_mul(n) / self.duration) as i32;
        let entering = !self.running && self.mode != 36;
        let alpha = if entering {
            scale(255).min(255) as u8
        } else {
            255
        };
        // Native phase changes consume a draw pass. Only the descending
        // 58px cells (5/6) also paint on the boundary pass.
        if entering && elapsed >= self.duration && self.mode != 6 {
            self.running = true;
            if self.mode != 5 {
                if self.mode != 1 {
                    self.start = now;
                }
                self.frame = 1;
                return EMPTY;
            }
        }
        let single = match self.mode {
            0 | 1 => {
                let (size, full) = if entering {
                    (scale(58), 58)
                } else if self.mode == 1 {
                    let angle = scale(180);
                    if angle >= 180 {
                        self.start = now;
                    }
                    ((12.0 * f64::from(angle).to_radians().sin()) as i32, 12)
                } else {
                    (0, 0)
                };
                let offset = full / 2 - (size >> 1);
                draw(
                    tile(0, 0, 58),
                    x + offset,
                    y + offset,
                    self.w + size - full,
                    self.h + size - full,
                    alpha,
                )
            }
            5 | 6 => {
                if self.mode == 6 && elapsed >= 3 * self.duration {
                    self.running = true;
                }
                let dy = if entering { scale(16) } else { 16 };
                let (top, dy) = if self.mode == 6 {
                    (58, dy.min(16))
                } else {
                    (0, dy)
                };
                draw(tile(58, top, 58), x, y + dy, self.w, 58, alpha)
            }
            10 | 11 | 15 | 20 | 25 | 30 => {
                let right = self.mode == 11;
                let side = if entering { scale(116) } else { 116 };
                let base = draw(
                    tile(if right { 116 } else { 0 }, 116, 116),
                    x + if right { 116 - side } else { 0 },
                    y + 116 - side,
                    side,
                    side,
                    alpha,
                );
                if entering {
                    return [base, None];
                }
                let mark = if self.mode == 30 {
                    let phase = elapsed.saturating_mul(180) / 1400;
                    if phase >= 180 {
                        self.start = now;
                    }
                    let angle = (24.0 * (phase as f64 * 2.0).to_radians().sin()) as i32;
                    Some(Draw {
                        src: tile(232, 116, 116),
                        dst: tile(x, y, 116),
                        alpha,
                        angle,
                    })
                } else {
                    let (left, top) = match self.mode {
                        10 => (116, 0),
                        11 => (116, 58),
                        15 => (174, 0),
                        20 => (290, 0),
                        25 => (232, 0),
                        _ => unreachable!(),
                    };
                    draw(tile(left, top, 58), x + 29, y + 29, 58, 58, alpha)
                };
                return [base, mark];
            }
            35 | 36 | 40 | 45 | 50 => {
                let period = if self.mode == 50 { 150 } else { 200 };
                if !entering && elapsed > period {
                    self.start = now;
                    self.frame = (self.frame + 1) % 3;
                }
                let mut left = x;
                if self.mode == 36 && !self.running {
                    if actor.1 >= 3 {
                        self.running = true;
                        self.start = now;
                        return EMPTY;
                    }
                    left += i32::from(actor.0) - 400;
                }
                let i = self.frame;
                let (sx, sy, w, h, opacity) = match self.mode {
                    35 | 36 => (0, 232 + 80 * i, 224, 80, alpha),
                    40 => (284, 232 + 56 * i, 50, 56, alpha),
                    45 => (224, 232 + 66 * i, 60, 66, alpha),
                    50 => (60 * i, 472, 60, 50, alpha - 60 * i as u8),
                    _ => unreachable!(),
                };
                draw(
                    RectI::new(sx, sy, w, h),
                    left,
                    y,
                    w as i32,
                    h as i32,
                    opacity,
                )
            }
            55 => {
                let d = scale(14);
                draw(RectI::new(224, 430, 50, 26), x - d, y + d, 50, 26, alpha)
            }
            _ => unreachable!(),
        };
        [single, None]
    }
}

impl ActorIcons {
    pub(crate) fn apply(
        &mut self,
        renderer: &mut Renderer,
        command: IconCommand,
        now_ms: u64,
    ) -> Result<(), String> {
        match command {
            IconCommand::Hide { slot } => self.slots[usize::from(slot)] = None,
            IconCommand::Show {
                slot,
                mode,
                x,
                y,
                width,
                height,
                duration_ms,
            } => {
                if self.sheet.is_none() {
                    let sheet = renderer
                        .bitmap("system", b"t_icon.bmp")
                        .map_err(|e| format!("{SHEET}: {e}"))?;
                    if sheet.width < 348 || sheet.height < 522 {
                        return Err(format!("truncated {SHEET} atlas"));
                    }
                    self.sheet = Some(sheet);
                }
                self.slots[usize::from(slot)] = Some(Icon {
                    mode,
                    x: x.into(),
                    y: y.into(),
                    w: width.into(),
                    h: height.into(),
                    duration: duration_ms.into(),
                    start: now_ms,
                    running: false,
                    frame: 0,
                });
            }
        }
        Ok(())
    }

    /// Sample once per native redraw, not once per presentation. Actor zero:
    /// signed center at +2F0, movement phase byte at +345.
    pub(crate) fn tick(&mut self, now_ms: u64, actor_zero: (i16, u8)) -> bool {
        let mut dirty = false;
        for (slot, previous) in self.slots.iter_mut().zip(&mut self.draws) {
            let next = slot
                .as_mut()
                .map_or(EMPTY, |icon| icon.sample(now_ms, actor_zero));
            dirty |= *previous != next;
            *previous = next;
            if slot
                .as_ref()
                .is_some_and(|icon| icon.running && matches!(icon.mode, 6 | 55))
            {
                *slot = None;
            }
        }
        dirty
    }

    pub(crate) fn append(&self, commands: &mut Vec<SceneCommand>) {
        let Some(sheet) = &self.sheet else { return };
        let mut uploaded = false;
        for (i, item) in self.draws.iter().flatten().enumerate() {
            let Some(d) = item else { continue };
            let (texture_id, source, destination) = if d.angle == 0 {
                if !uploaded {
                    commands.push(SceneCommand::UploadTexture {
                        resource_id: SHEET.into(),
                        frame: sheet.clone(),
                    });
                    uploaded = true;
                }
                (SHEET.to_owned(), Some(d.src), d.dst)
            } else {
                let id = format!("icon/rotate/{i}");
                let (frame, dst) = rotate(sheet, *d);
                commands.push(SceneCommand::UploadTexture {
                    resource_id: id.clone(),
                    frame,
                });
                (id, None, dst)
            };
            commands.push(SceneCommand::Sprite {
                id: format!("icon/{i}"),
                texture_id,
                source,
                destination,
                opacity: f32::from(d.alpha) / 255.0,
                blend: BlendMode::Alpha,
            });
        }
    }
}

// 4A3102 rotates the four corners about (58,58), truncating each
// transformed component. Invert those axes at destination pixel centers.
fn rotate(sheet: &TextureFrame, d: Draw) -> (TextureFrame, RectI) {
    let (sin, cos) = f64::from(d.angle).to_radians().sin_cos();
    let a = (58.0 * (cos - sin)) as i32;
    let b = (58.0 * (cos + sin)) as i32;
    let radius = a.abs().max(b.abs());
    let side = (radius * 2) as u32;
    let mut rgba = vec![0; (side * side * 4) as usize];
    let denom = 2 * (a * a + b * b);
    for (i, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = 2 * (i as i32 % side as i32 - radius) + 1;
        let y = 2 * (i as i32 / side as i32 - radius) + 1;
        let u = denom + (a + b) * x + (b - a) * y;
        let v = denom + (a - b) * x + (a + b) * y;
        if (0..2 * denom).contains(&u) && (0..2 * denom).contains(&v) {
            let sx = d.src.x + 58 * u / denom;
            let sy = d.src.y + 58 * v / denom;
            let offset = ((sy as u32 * sheet.width + sx as u32) * 4) as usize;
            pixel.copy_from_slice(&sheet.rgba8.as_slice()[offset..offset + 4]);
        }
    }
    (
        TextureFrame::from_vec(side, side, rgba).unwrap(),
        tile(d.dst.x + 58 - radius, d.dst.y + 58 - radius, side),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon(mode: u8) -> Icon {
        Icon {
            mode,
            x: 40,
            y: 80,
            w: 58,
            h: 58,
            start: 0,
            duration: 100,
            running: false,
            frame: 0,
        }
    }

    #[test]
    fn right_bubble_grows_from_lower_right_then_adds_mark() {
        let mut icon = icon(11);
        let half = icon.sample(50, (0, 0))[0].unwrap();
        assert_eq!(half.dst, tile(98, 138, 58));
        assert_eq!(half.alpha, 127);
        assert!(icon.sample(100, (0, 0))[0].is_none());
        let full = icon.sample(101, (0, 0));
        assert_eq!(full[0].unwrap().dst, tile(40, 80, 116));
        assert_eq!(full[1].unwrap().src, tile(116, 58, 58));
    }

    #[test]
    fn strict_frame_threshold_and_actor_release() {
        let mut icon = icon(36);
        icon.duration = 0;
        let held = icon.sample(200, (380, 2))[0].unwrap();
        assert_eq!((held.dst.x, held.src.y), (20, 232));
        assert!(icon.sample(201, (380, 3))[0].is_none());
        let released = icon.sample(202, (380, 3))[0].unwrap();
        assert_eq!((released.dst.x, released.src.y), (40, 312));
    }

    #[test]
    fn one_shot_clears_without_erasing_other_slots() {
        let mut icons = ActorIcons::default();
        icons.slots[4] = Some(icon(6));
        icons.slots[0] = Some(icon(5));
        assert!(icons.tick(300, (0, 0)));
        assert_eq!(icons.draws[4][0].unwrap().dst.y, 96);
        assert!(icons.tick(301, (0, 0)));
        assert!(icons.draws[4][0].is_none());
        assert_eq!(icons.draws[0][0].unwrap().dst.y, 96);
        assert!(!icons.tick(302, (0, 0)));
    }
}
