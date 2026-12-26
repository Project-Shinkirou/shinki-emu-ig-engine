use super::*;

pub(super) struct Transition {
    duration: u32,
    operation: Operation,
}

enum Operation {
    Present {
        effect: u8,
        target: TextureFrame,
        mask: Option<TextureFrame>,
    },
    Icon {
        sheet: TextureFrame,
        origin: [i32; 2],
        cell: u8,
    },
    EmptyCrossfade,
    Pulse(u8),
    WindowShake(TextureFrame),
    Pan {
        layer: u8,
        curve: u8,
        blend: u8,
        from: [i16; 2],
        to: [i16; 2],
    },
}

impl Renderer {
    pub(crate) fn transition_duration(&self) -> Option<u32> {
        self.planes
            .transition
            .as_ref()
            .map(|transition| transition.duration)
    }

    pub(super) fn start_transition(
        &mut self,
        command: Command<'_>,
    ) -> Result<Option<Arc<Vec<u8>>>, String> {
        let (duration, operation) = match command {
            // 41FBDF copies the front first. 41FC04 and the final copy at
            // 4522CD reject the empty source rectangle via 40CE90.
            Command::Present {
                effect: 39,
                duration,
            } if self.planes.empty_source => {
                self.planes.empty_source = false;
                (duration, Operation::EmptyCrossfade)
            }
            Command::Present { effect, duration } => {
                let supported = match self.dialect {
                    Dialect::E2 => {
                        matches!(effect, 0 | 1 | 3 | 5..=7 | 18 | 22 | 24 | 25 | 30 | 38..=59 | 62 | 63 | 65 | 67)
                    }
                    Dialect::E1 => matches!(effect, 0 | 5..=7 | 26 | 30 | 39..=59),
                    Dialect::O1 => false,
                };
                if !supported {
                    return Err(format!("unsupported present effect {effect}"));
                }
                let target = viewport(self.planes.layer(1)?, 0, 0);
                let mask = if (40..=59).contains(&effect) {
                    let file = format!("mask{:02}.bmp", effect - 39);
                    let mask = self.bitmap("bmp", file.as_bytes())?;
                    if rect(&mask) != screen() {
                        return Err("unexpected mask dimensions".into());
                    }
                    Some(mask)
                } else {
                    None
                };
                (
                    duration,
                    Operation::Present {
                        effect,
                        target,
                        mask,
                    },
                )
            }
            Command::Pulse {
                effect: 15,
                duration,
            } if self.dialect == Dialect::E2 => {
                let file: &[u8] = match self.window {
                    1 => b"window3.bmp",
                    2 => b"window2.bmp",
                    _ => b"window.bmp",
                };
                let window = self.bitmap("system", file)?;
                (duration, Operation::WindowShake(window))
            }
            Command::Pulse { effect, duration } => {
                if !(effect == 3 || self.dialect == Dialect::E2 && matches!(effect, 0..=2 | 4)) {
                    return Err(format!("unsupported pulse effect {effect}"));
                }
                (duration, Operation::Pulse(effect))
            }
            Command::Pan {
                layer,
                curve,
                blend,
                from,
                to,
                duration,
            } => {
                if !(1..=2).contains(&layer) || curve > 4 || blend > 3 {
                    return Err(format!(
                        "unsupported pan layer {layer} curve {curve} blend {blend}"
                    ));
                }
                self.planes.layer(layer)?;
                (
                    duration,
                    Operation::Pan {
                        layer,
                        curve,
                        blend,
                        from,
                        to,
                    },
                )
            }
            _ => return Err("not a timed layer command".into()),
        };
        self.planes.transition = Some(Transition {
            duration,
            operation,
        });
        if duration == 0 {
            self.transition(0).map(Some)
        } else {
            Ok(None)
        }
    }

    /// Absolute elapsed engine milliseconds. A skip is an endpoint sample,
    /// not a cancellation: it must commit the same front and release the source.
    pub(crate) fn transition(&mut self, elapsed_ms: u32) -> Result<Arc<Vec<u8>>, String> {
        let state = self
            .planes
            .transition
            .as_ref()
            .ok_or("no active transition")?;
        let front = &self.planes.front;
        if elapsed_ms >= state.duration {
            let result = match &state.operation {
                Operation::EmptyCrossfade => front.clone(),
                Operation::WindowShake(window) => {
                    let mut bytes = front.rgba8.as_slice().to_vec();
                    blit(&mut bytes, WIDTH, [9, 429], window, rect(window), true);
                    self.planes.pending = None;
                    self.planes.transition = None;
                    return Ok(Arc::new(bytes));
                }
                Operation::Icon {
                    sheet,
                    origin,
                    cell,
                } => {
                    // 45D5E5 commits to the scene before the next dialogue redraw.
                    icon(
                        self.planes.front.rgba8.make_mut_for_update(),
                        sheet,
                        *origin,
                        *cell,
                        1,
                        1,
                    );
                    self.planes.transition = None;
                    return Ok(self.current_frame());
                }
                Operation::Present {
                    effect: 3, target, ..
                } => TextureFrame::from_vec(WIDTH, HEIGHT, mosaic(target, 32)).unwrap(),
                Operation::Present { target, .. } => target.clone(),
                Operation::Pulse(_) | Operation::Pan { blend: 2, .. } => front.clone(),
                Operation::Pan { layer, to, .. } => {
                    viewport(self.planes.layer(*layer)?, to[0].into(), to[1].into())
                }
            };
            #[cfg(not(target_arch = "wasm32"))]
            if let Operation::Present { effect, .. } = &state.operation {
                self.planes.front_plan = self.planes.pending_plan.take().and_then(|snapshot| {
                    if *effect == 3 {
                        return None;
                    }
                    Some(
                        snapshot
                            .take_for(self.planes.pending.as_ref()?)?
                            .bind(&result),
                    )
                });
            }
            if matches!(state.operation, Operation::Pan { layer: 2, .. }) {
                self.planes.secondary = None;
            } else {
                self.planes.pending = None;
            }
            self.planes.front = result;
            self.planes.transition = None;
            return Ok(self.current_frame());
        }
        let progress = (u64::from(elapsed_ms) * 255 / u64::from(state.duration)) as u8;
        let bytes = match &state.operation {
            Operation::EmptyCrossfade => return Ok(self.current_frame()),
            Operation::Icon {
                sheet,
                origin,
                cell,
            } => {
                let mut bytes = front.rgba8.as_slice().to_vec();
                icon(
                    &mut bytes,
                    sheet,
                    *origin,
                    *cell,
                    elapsed_ms,
                    state.duration,
                );
                bytes
            }
            Operation::Present {
                effect,
                target,
                mask,
            } => present(
                self.dialect,
                *effect,
                progress,
                elapsed_ms,
                front,
                target,
                mask.as_ref(),
            ),
            Operation::Pulse(effect) => {
                pulse(*effect, elapsed_ms, front, self.planes.base.as_ref())
            }
            Operation::WindowShake(window) => {
                let phase = (elapsed_ms / 97 % 4) as usize;
                let at = [[1, 421], [17, 437], [17, 421], [1, 437]][phase];
                let mut bytes = front.rgba8.as_slice().to_vec();
                blit(&mut bytes, WIDTH, at, window, rect(window), true);
                bytes
            }
            Operation::Pan {
                layer,
                curve,
                blend,
                from,
                to,
            } => {
                let [x, y] = position(*curve, *from, *to, elapsed_ms, state.duration);
                let image = self.planes.layer(*layer)?;
                let mut out = front.rgba8.as_slice().to_vec();
                if *blend == 0 {
                    blit(
                        &mut out,
                        WIDTH,
                        [0, 0],
                        image,
                        RectI::new(x, y, WIDTH, HEIGHT),
                        false,
                    );
                } else {
                    let alpha = if *blend == 1 {
                        progress
                    } else {
                        255 - progress
                    };
                    let source = viewport(image, x, y);
                    if *blend == 3 {
                        out.fill(0);
                    }
                    for (d, s) in out
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(source.rgba8.as_slice().as_chunks::<4>().0)
                    {
                        mix(d, s, alpha);
                    }
                }
                out
            }
        };
        Ok(Arc::new(bytes))
    }
}

fn position(curve: u8, from: [i16; 2], to: [i16; 2], elapsed: u32, duration: u32) -> [i32; 2] {
    let angle = (u64::from(elapsed) * 90 / u64::from(duration)) as u32;
    if curve >= 3 && angle == 0 {
        return from.map(i32::from);
    }
    let radians = f64::from(angle).to_radians();
    let ratio = match curve {
        1 => radians.sin(),
        2 => radians.cos(),
        3 => (10.0 * radians.sin()).log10(),
        4 => (10.0 * radians.cos()).log10(),
        _ => 0.0,
    };
    std::array::from_fn(|i| {
        let a = i32::from(from[i]);
        let delta = i32::from(to[i]) - a;
        if curve == 0 {
            a + (i64::from(delta) * i64::from(elapsed) / i64::from(duration)) as i32
        } else {
            (f64::from(a) + f64::from(delta) * ratio) as i32
        }
    })
}

// Epsilon's transfer routines use 8-bit fractions and a separate final copy.
pub(super) fn mix(out: &mut [u8], next: &[u8], alpha: u8) {
    for c in 0..3 {
        let old = i32::from(out[c]);
        out[c] = (old + (((i32::from(next[c]) - old) * i32::from(alpha)) >> 8)) as u8;
    }
    out[3] = 255;
}

fn pulse(effect: u8, elapsed: u32, front: &TextureFrame, base: Option<&TextureFrame>) -> Vec<u8> {
    if effect >= 3 {
        return if (elapsed / 121).is_multiple_of(2) {
            let color = if effect == 3 {
                [255; 4]
            } else {
                [174, 0, 0, 255]
            };
            color.repeat((WIDTH * HEIGHT) as usize)
        } else {
            front.rgba8.as_slice().to_vec()
        };
    }
    let phase = (elapsed / 97 % 4) as usize;
    let [x, y] = match effect {
        0 => [[-16, -16], [16, 16], [16, -16], [-16, 16]][phase],
        1 => [[-16, 0], [0, 0], [16, 0], [0, 0]][phase],
        _ => [[0, -16], [0, 0], [0, 16], [0, 0]][phase],
    };
    let mut out = base.unwrap_or(front).rgba8.as_slice().to_vec();
    blit(&mut out, WIDTH, [x, y], front, screen(), false);
    out
}

fn mosaic(target: &TextureFrame, block: usize) -> Vec<u8> {
    let bytes = target.rgba8.as_slice();
    let stride = WIDTH as usize * 4;
    let mut out = vec![0; bytes.len()];
    for (y, row) in out.chunks_exact_mut(stride).enumerate() {
        let start = (y / block * block) * stride;
        for (i, tile) in row.chunks_mut(4 * block).enumerate() {
            let source = start + i * block * 4;
            for pixel in tile.as_chunks_mut::<4>().0 {
                pixel.copy_from_slice(&bytes[source..source + 4]);
            }
        }
    }
    out
}

fn next_rand(seed: &mut u32) -> i32 {
    *seed = seed.wrapping_mul(214013).wrapping_add(2531011);
    ((*seed >> 16) & 0x7fff) as i32
}

fn scatter(out: &mut [u8], target: &TextureFrame, progress: u8) {
    // The original builds its byte table with srand(0) in 41B3A0.
    let mut seed = 0;
    let noise: [i32; 256] = std::array::from_fn(|_| next_rand(&mut seed) & 255);
    let distance = 1400 - ((1400 * i32::from(progress)) >> 8);
    let source = target.rgba8.as_slice();
    for y in (0..600i32).step_by(4) {
        for x in (0..800i32).step_by(4) {
            let mut dx = x - 400;
            let mut dy = y - 300;
            let radius = ((dx * dx + dy * dy) as f64).sqrt() as i32;
            if radius != 0 {
                dx = dx * 256 / radius;
                dy = dy * 256 / radius;
            }
            let tx = x + ((noise[((x + y * 13) & 255) as usize] * dx * distance) >> 16);
            let ty = y + ((noise[((x + y * 19 + 1) & 255) as usize] * dy * distance) >> 16);
            if !(0..800).contains(&tx) || !(0..600).contains(&ty) {
                continue;
            }
            for row in 0..4.min(600 - ty) {
                for col in 0..4.min(800 - tx) {
                    let src = ((y + row) * 800 + x + col) as usize * 4;
                    let dst = ((ty + row) * 800 + tx + col) as usize * 4;
                    mix(&mut out[dst..dst + 4], &source[src..src + 4], progress);
                }
            }
        }
    }
}

fn present(
    dialect: Dialect,
    effect: u8,
    progress: u8,
    elapsed: u32,
    front: &TextureFrame,
    target: &TextureFrame,
    mask: Option<&TextureFrame>,
) -> Vec<u8> {
    let p = i32::from(progress);
    if matches!(effect, 3 | 38) {
        let factor = if effect == 3 { p } else { 256 - p };
        return mosaic(target, 1 + (factor / 8) as usize);
    }
    let mut out = front.rgba8.as_slice().to_vec();
    if let Some(mask) = mask {
        let threshold = 256 - ((320 * p) >> 8);
        let weights: [u8; 256] =
            std::array::from_fn(|i| ((i as i32 - threshold) * 4).clamp(0, 255) as u8);
        for ((dst, src), m) in out
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(target.rgba8.as_slice().as_chunks::<4>().0)
            .zip(mask.rgba8.as_slice().as_chunks::<4>().0)
        {
            mix(dst, src, weights[m[2] as usize]);
        }
        return out;
    }
    match effect {
        5..=7 | 30 => {
            let count = if effect == 7 { 30 } else { 40 };
            for index in 0..count {
                let amount = (60 * p / 256 - index).clamp(0, 20) as u32;
                if amount == 0 {
                    break;
                }
                let mut strip = |x, y, w, h| {
                    blit(
                        &mut out,
                        WIDTH,
                        [x, y],
                        target,
                        RectI::new(x, y, w, h),
                        false,
                    );
                };
                match effect {
                    5 => strip(index * 20, 0, amount, HEIGHT),
                    6 => strip(780 - index * 20, 0, amount, HEIGHT),
                    7 => strip(0, index * 20, WIDTH, amount),
                    _ => {
                        strip(400 + index * 20, 0, amount, HEIGHT);
                        strip(400 - index * 20, 0, amount, HEIGHT);
                    }
                }
            }
        }
        18 => scatter(&mut out, target, progress),
        1 | 22 | 24 | 25 | 26 => {
            let mut seed = elapsed;
            if effect == 1 {
                for _ in 0..256 {
                    next_rand(&mut seed);
                }
            }
            for y in 0..600 {
                let mut row = RectI::new(0, y, WIDTH, 1);
                if effect == 26 {
                    let speed =
                        16 + next_rand(&mut seed).cast_unsigned().wrapping_mul(elapsed) % 10;
                    row.width = speed * (1 + 40 * progress as u32 / 256);
                }
                let shift = match effect {
                    1 => next_rand(&mut seed) % (256 - p) - (256 - p) / 2,
                    26 => 0,
                    _ => {
                        let phase = if effect == 22 { y % 512 } else { y % 64 * 8 };
                        let cosine = (65536.0
                            * (f64::from(phase) * std::f64::consts::PI / 256.0).cos())
                            as i32;
                        let amplitude = match effect {
                            22 => 2 * (255 - p),
                            24 => 255 - p,
                            _ => p,
                        };
                        (cosine * amplitude) >> 16
                    }
                };
                if matches!(effect, 24 | 25) {
                    let alpha = if effect == 24 {
                        progress
                    } else {
                        (255 - ((p * p) >> 8)) as u8
                    };
                    let start = (y * 800 * 4) as usize;
                    let source = &target.rgba8.as_slice()[start..start + 3200];
                    let previous = &front.rgba8.as_slice()[start..start + 3200];
                    for (x, dst) in out[start..start + 3200].as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let sx = x as i32 - shift;
                        if (0..800).contains(&sx) {
                            let i = sx as usize * 4;
                            if effect == 25 {
                                dst.copy_from_slice(&source[i..i + 4]);
                            }
                            let src = if effect == 24 { source } else { previous };
                            mix(dst, &src[i..i + 4], alpha);
                        }
                    }
                } else {
                    blit(&mut out, WIDTH, [shift, y], target, row, false);
                }
            }
        }
        _ => {
            let next = target.rgba8.as_slice();
            let diameter = 1400 * p / 256;
            let patterns = [
                0x2080, 0xa0a0, 0xa1a4, 0xa5a5, 0xada7, 0xafaf, 0xefbf, 0xffff,
            ];
            for (i, (dst, src)) in out
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(next.as_chunks::<4>().0)
                .enumerate()
            {
                let x = (i % 800) as i32;
                let y = (i / 800) as i32;
                let weight = match (dialect, effect) {
                    (Dialect::E2, 0) => {
                        if 4 * ((x - 400).pow(2) + (y - 300).pow(2)) >= diameter * diameter {
                            continue;
                        }
                        256
                    }
                    (Dialect::E1, 39) => {
                        let bit = (x % 4) * 4 + y % 4;
                        if patterns[(p / 32) as usize] & (0x8000 >> bit) == 0 {
                            continue;
                        }
                        256
                    }
                    (_, 62) => 1056 * p / 256 - x,
                    (_, 63) => 1056 * p / 256 - (800 - x),
                    (_, 65) => 856 * p / 256 - (600 - y),
                    (_, 67) => 856 * p / 512 - (y - 300).abs(),
                    _ => p,
                };
                if weight >= 255 {
                    dst.copy_from_slice(src);
                } else if weight > 0 {
                    mix(dst, src, weight as u8);
                }
            }
        }
    }
    out
}

impl Transition {
    pub(super) fn icon(
        sheet: TextureFrame,
        origin: [i32; 2],
        cell: u8,
        duration: u32,
    ) -> Result<Self, String> {
        if sheet.width != 290 || sheet.height != 116 {
            return Err("unexpected E2 icon sheet".into());
        }
        Ok(Self {
            duration,
            operation: Operation::Icon {
                sheet,
                origin,
                cell,
            },
        })
    }
}

// 45D6DF: cells 0/5 expand from center; 1/6 start 16 pixels above the anchor.
fn icon(
    dst: &mut [u8],
    sheet: &TextureFrame,
    [mut x, mut y]: [i32; 2],
    cell: u8,
    elapsed: u32,
    duration: u32,
) {
    let scale = |n: u64| (n * u64::from(elapsed) / u64::from(duration)) as i32;
    let size = if cell.is_multiple_of(5) {
        let radius = scale(29);
        x += 29 - radius;
        y += 29 - radius;
        radius * 2
    } else {
        let offset = 16 - scale(16);
        y -= offset;
        58
    };
    let opacity = scale(254) as u32;
    let src = sheet.rgba8.as_slice();
    for row in 0..size {
        if !(0..HEIGHT as i32).contains(&(y + row)) {
            continue;
        }
        for col in 0..size {
            if !(0..WIDTH as i32).contains(&(x + col)) {
                continue;
            }
            let sx = i32::from(cell % 5) * 58 + col * 58 / size;
            let sy = i32::from(cell / 5) * 58 + row * 58 / size;
            let s = ((sy * 290 + sx) * 4) as usize;
            let d = (((y + row) * WIDTH as i32 + x + col) * 4) as usize;
            let alpha = u32::from(src[s + 3]) * opacity / 255;
            for c in 0..3 {
                dst[d + c] = ((u32::from(dst[d + c]) * (255 - alpha)
                    + u32::from(src[s + c]) * alpha)
                    / 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expression_endpoint_survives_redraw_and_skip() {
        let mut renderer = Renderer::new(std::path::Path::new("."), Dialect::E2).unwrap();
        for (elapsed, cell) in [(500, 6), (700, 0)] {
            renderer.planes.front = solid(WIDTH, HEIGHT, BLACK);
            renderer.planes.transition =
                Some(Transition::icon(solid(290, 116, [255; 4]), [0, 0], cell, 500).unwrap());
            let _ = renderer.transition(250).unwrap();
            assert_eq!(&renderer.front_pixels()[..4], &BLACK);
            let result = renderer.transition(elapsed).unwrap();
            assert_eq!(&result[..4], &[254, 254, 254, 255]);
            assert_eq!(renderer.front_pixels(), result.as_slice());
            assert!(renderer.planes.transition.is_none());
        }
    }

    #[test]
    fn expression_motion_keeps_the_actor_anchor() {
        let sheet = solid(290, 116, [255; 4]);
        let mut pixels = vec![0; WIDTH as usize * 100 * 4];
        for (cell, x, y, size) in [
            (1, 20, 12, 58),
            (6, 20, 12, 58),
            (0, 35, 35, 28),
            (5, 35, 35, 28),
        ] {
            pixels.fill(0);
            icon(&mut pixels, &sheet, [20, 20], cell, 1, 2);
            let at = |x: usize, y: usize| pixels[4 * (y * WIDTH as usize + x)];
            assert_eq!(at(x, y), 127);
            assert_eq!(at(x - 1, y), 0);
            assert_eq!(at(x, y - 1), 0);
            assert_eq!(at(x + size - 1, y + size - 1), 127);
            assert_eq!(at(x + size, y), 0);
        }
    }

    #[test]
    fn reverse_pan_keeps_signed_offsets_and_truncates_motion() {
        assert_eq!(position(0, [5, -2], [-5, 8], 1, 3), [2, 1]);
        assert_eq!(position(1, [0, 0], [100, 0], 1, 2), [70, 0]);
    }

    #[test]
    fn revisions_assign_different_transfers_to_effect_39() {
        let old = solid(WIDTH, HEIGHT, BLACK);
        let new = solid(WIDTH, HEIGHT, [255; 4]);
        let render = |dialect| present(dialect, 39, 128, 250, &old, &new, None);
        let e2 = render(Dialect::E2);
        assert_eq!(&e2[..4], &[127, 127, 127, 255]);
        let e1 = render(Dialect::E1);
        assert_eq!(&e1[..4], &[255; 4]);
        assert_eq!(&e1[4..8], &[255; 4]);
        assert_eq!(&e1[12..16], &BLACK);
    }

    #[test]
    fn mask_reads_native_blue_not_red() {
        let old = solid(WIDTH, HEIGHT, BLACK);
        let new = solid(WIDTH, HEIGHT, [255; 4]);
        let mut mask = solid(WIDTH, HEIGHT, [255, 0, 0, 255]);
        mask.rgba8.make_mut_for_update()[6] = 255;
        let pixels = present(Dialect::E2, 40, 128, 250, &old, &new, Some(&mask));
        assert_eq!(&pixels[..4], &BLACK);
        assert_eq!(&pixels[4..8], &[254, 254, 254, 255]);
    }
}
