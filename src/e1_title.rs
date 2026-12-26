//! E1 4381B0 / 4B6490. Startup passes its final image to title state 01.
use crate::render::image_asset;
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{path::Path, sync::Arc};
use system_epsilon::{Revision, save::Config};

type Frame = Arc<Vec<u8>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Start,
    Load,
    Config,
    Extra,
    Exit,
}

// SetRect at 4B61AA. The expanding selection has its own origin and width.
const ROWS: [(Action, i32, i32, i32); 5] = [
    (Action::Start, 80, 282, 30),
    (Action::Load, 104, 338, 55),
    (Action::Config, 128, 398, 70),
    (Action::Extra, 148, 458, 95),
    (Action::Exit, 168, 516, 118),
];

fn unlocked(config: &Config) -> Result<bool, String> {
    if config.revision() != Revision::E1 {
        return Err("E1 title requires E1 config".into());
    }
    // 4B6C99 sums eight bytes at 5B9CC08, relative to 5B9CA30.
    Ok(config.as_bytes()[0x1d8..0x1e0]
        .iter()
        .copied()
        .fold(0u8, u8::wrapping_add)
        != 0)
}

fn hit(x: f32, y: f32) -> Option<usize> {
    ROWS.iter().position(|&(_, left, top, _)| {
        (left as f32..(left + 72) as f32).contains(&x)
            && (top as f32..(top + 44) as f32).contains(&y)
    })
}

fn step(row: Option<usize>, up: bool) -> usize {
    match (row, up) {
        (None, true) => 0,
        (None, false) => 4,
        (Some(i), true) => (i + 4) % 5,
        (Some(i), false) => (i + 1) % 5,
    }
}

// 438680 substeps 0,1,2,3,4,5,8 then 438B20. The title's own
// crossfade (4B766F) is visible on return from a black modal backdrop.
const INTRO: u32 = 17_500;
const TITLE: u32 = INTRO + 800;
const CROSS: u32 = TITLE + 500;
const STRIPS: u32 = CROSS + 300;
const SHADOW: u32 = STRIPS + 800;
const LABELS: u32 = SHADOW + 500;
const READY: u32 = LABELS + 1300;
const ENDPOINTS: [u32; 13] = [
    2500, 5000, 7500, 10000, 12500, 15000, INTRO, TITLE, CROSS, STRIPS, SHADOW, LABELS, READY,
];

fn intro_alpha(elapsed: u32, duration: u32) -> f32 {
    (255 * elapsed.min(duration) / duration) as f32 / 255.
}

fn pulse(ms: u32, duration: u32) -> f32 {
    let degrees = ms * 180 / duration;
    (degrees as f32).to_radians().sin().max(0.0)
}

pub(crate) struct Title {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) gpu: Option<crate::render::gpu::Title>,
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    time: u32,
    returning: bool,
    selected: Option<usize>,
    extra: bool,
    cursor: Option<usize>,
    effects_off: bool,
    control: [bool; 2],
    confirm_sound: bool,
    closing: Option<(usize, u32)>,
    glint: usize,
    glint_ms: u32,
    random: u32,
}

impl Title {
    pub(crate) fn new(root: &Path, config: &Config) -> Result<Self, String> {
        let extra = unlocked(config)?;
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: 800,
                height: 600,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: "epsilon-e1-title".into(),
            })
            .map_err(|e| e.to_string())?;
        let mut commands = Vec::with_capacity(20);
        for (id, width, height) in [
            ("logo01", 800, 600),
            ("logo02", 800, 600),
            ("logo04", 800, 600),
            ("title_bg", 800, 600),
            ("title_p00", 226, 220),
            ("title_p01", 124, 220),
            ("title_p", 72, 220),
            ("title_p02", 489, 555),
            ("title_p03", 377, 640),
            ("title_p04", 578, 600),
        ] {
            let path = format!("system/{id}.bmp");
            let frame =
                image_asset(root, &path, None).map_err(|e| format!("E1 title {path}: {e}"))?;
            if frame.width < width || frame.height < height {
                return Err(format!("undersized E1 title asset {path}"));
            }
            commands.push(SceneCommand::UploadTexture {
                resource_id: id.into(),
                frame,
            });
        }
        Ok(Self {
            cpu,
            #[cfg(not(target_arch = "wasm32"))]
            gpu: None,
            commands,
            time: 0,
            returning: false,
            selected: None,
            extra,
            cursor: None,
            effects_off: config.as_bytes()[0x25] != 0,
            control: [false; 2],
            confirm_sound: false,
            closing: None,
            glint: 0,
            glint_ms: 0,
            random: 1,
        })
    }

    pub(crate) fn resume(&mut self, config: &Config) {
        // 41FFD4 on load; 41C363 updates the same latch in settings.
        self.effects_off = config.as_bytes()[0x25] != 0;
        self.extra = config.as_bytes()[0x1d8..0x1e0]
            .iter()
            .any(|&flag| flag != 0);
        self.time = TITLE;
        self.returning = true;
        self.selected = None;
        self.cursor = None;
        self.closing = None;
        self.control = [false; 2];
        self.confirm_sound = false;
        self.glint_ms = 0;
    }

    pub(crate) fn bgm(&self) -> Option<&'static str> {
        (self.time >= TITLE && !matches!(self.closing, Some((0, _)))).then_some("bgm14a")
    }

    pub(crate) fn take_selection_sound(&mut self) -> bool {
        std::mem::take(&mut self.confirm_sound)
    }

    fn choose(&mut self, row: Option<usize>) {
        // 4B88D9 suppresses highlight after navigation, not before cursor movement.
        self.cursor = row;
        self.selected = row.filter(|&i| i != 3 || self.extra);
    }

    fn next_glint(&mut self, tick: u32) {
        // 4B8946: CRT rand() * clock, low three bits, excluding the previous strip.
        // Use the session clock, not wall time (the native loop waits for a new tick).
        let mut clock = tick;
        loop {
            self.random = self.random.wrapping_mul(214013).wrapping_add(2531011);
            let index = ((self.random >> 16).wrapping_mul(clock) & 7) as usize;
            if index != self.glint {
                self.glint = index;
                break;
            }
            clock = clock.wrapping_add(1);
        }
    }

    pub(crate) fn tick(
        &mut self,
        delta_ms: u32,
        input: &[RuntimeEvent],
    ) -> Result<(Option<Frame>, Option<Action>), String> {
        let mut confirm = false;
        for event in input {
            match *event {
                RuntimeEvent::Key {
                    code: KeyCode::ControlLeft,
                    state,
                    ..
                } => {
                    self.control[0] = state != KeyState::Released;
                }
                RuntimeEvent::Key {
                    code: KeyCode::ControlRight,
                    state,
                    ..
                } => {
                    self.control[1] = state != KeyState::Released;
                }
                RuntimeEvent::WindowFocused { focused: false } => self.control = [false; 2],
                RuntimeEvent::PointerMove { x, y } => self.choose(hit(x, y)),
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                } => confirm = true,
                _ if self.time < READY || self.closing.is_some() => continue,
                RuntimeEvent::Wheel { delta_y, .. } if delta_y != 0.0 => {
                    self.choose(Some(step(self.cursor, delta_y > 0.0)));
                }
                RuntimeEvent::Key {
                    code,
                    state: KeyState::Pressed | KeyState::Repeated,
                    ..
                } => match code {
                    KeyCode::ArrowUp | KeyCode::Numpad8 => {
                        self.choose(Some(step(self.cursor, true)))
                    }
                    KeyCode::ArrowDown | KeyCode::Numpad2 => {
                        self.choose(Some(step(self.cursor, false)))
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        let skip = self.effects_off || self.control.contains(&true);
        let mut action = None;
        if let Some((index, elapsed)) = &mut self.closing {
            let next = if *elapsed < 800 { 800 } else { 1800 };
            *elapsed = if skip || (confirm && *elapsed >= 800) {
                next
            } else {
                elapsed.saturating_add(delta_ms).min(1800)
            };
            if *elapsed == 1800 {
                action = Some(ROWS[*index].0);
            }
        } else if self.time < READY {
            self.time = if skip || (self.time >= TITLE && confirm) {
                ENDPOINTS.into_iter().find(|&end| end > self.time).unwrap()
            } else {
                self.time.saturating_add(delta_ms).min(READY)
            };
            if self.time == READY {
                self.next_glint(self.time);
            }
        } else {
            self.glint_ms = self.glint_ms.saturating_add(delta_ms);
            if self.glint_ms >= 12000 {
                self.next_glint(self.glint_ms);
                self.glint_ms = 0;
            }
            if confirm && let Some(index) = self.selected {
                self.closing = Some((index, 0));
                self.confirm_sound = true;
            }
        }
        let frame = self.draw()?;
        Ok((Some(frame), action))
    }

    fn draw(&mut self) -> Result<Frame, String> {
        let c = &mut self.commands;
        let t = self.time;
        c.push(SceneCommand::clear([0, 0, 0, 255]));
        if t < INTRO {
            let stage = t / 2500;
            let fade = intro_alpha(t % 2500, 2500);
            for (i, id) in ["logo01", "logo02", "logo04"].into_iter().enumerate() {
                let start = i as u32 * 2;
                if stage == start || stage == start + 1 || stage == start + 2 {
                    full(c, id, if stage == start { fade } else { 1.0 });
                }
            }
            if stage == 6 {
                wash(c, 255, fade);
            }
        } else if t < TITLE {
            c.push(SceneCommand::clear([255; 4]));
            full(c, "title_bg", intro_alpha(t - INTRO, 800));
        } else {
            let opacity = if self.returning {
                ((t - TITLE) as f32 / 500.0).min(1.0)
            } else {
                1.0
            };
            full(c, "title_bg", opacity);
            if (CROSS..SHADOW).contains(&t) {
                entrance(c, t - CROSS);
            } else if t >= SHADOW {
                if t >= READY {
                    glint(c, self.glint, pulse(self.glint_ms, 12000));
                }
                let shadow = (t - SHADOW).min(500);
                sprite(
                    c,
                    "title_p04",
                    (289, 0, 289, 600),
                    (460 + (shadow * 3 / 500) as i32, (shadow * 7 / 500) as i32),
                    shadow.min(300) as f32 / 300.0,
                );
                sprite(c, "title_p04", (0, 0, 289, 600), (460, 0), 1.0);
                if t >= LABELS {
                    labels(c, t - LABELS, self.extra, self.selected, self.closing);
                }
                if let Some((_, ms)) = self.closing
                    && ms > 800
                {
                    wash(c, 0, (ms - 800) as f32 / 1000.0);
                }
            }
        }
        let frame = self.cpu.capture_frame(c).map_err(|e| e.to_string())?;
        let pixels = Arc::new(frame.bytes);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(gpu) = &mut self.gpu {
            gpu.capture(&pixels, c);
        }
        c.clear();
        Ok(pixels)
    }
}

type Crop = (i32, i32, u32, u32);

fn scaled(c: &mut Vec<SceneCommand>, id: &str, src: Crop, dst: Crop, opacity: f32) {
    if opacity <= 0.0 || dst.2 == 0 || dst.3 == 0 {
        return;
    }
    c.push(SceneCommand::Sprite {
        id: format!("{id}-{}", c.len()),
        texture_id: id.into(),
        source: Some(RectI::new(src.0, src.1, src.2, src.3)),
        destination: RectI::new(dst.0, dst.1, dst.2, dst.3),
        opacity,
        blend: BlendMode::Alpha,
    });
}

fn sprite(c: &mut Vec<SceneCommand>, id: &str, src: Crop, at: (i32, i32), opacity: f32) {
    scaled(c, id, src, (at.0, at.1, src.2, src.3), opacity);
}

fn full(c: &mut Vec<SceneCommand>, id: &str, opacity: f32) {
    sprite(c, id, (0, 0, 800, 600), (0, 0), opacity);
}

fn wash(c: &mut Vec<SceneCommand>, value: u8, opacity: f32) {
    c.push(SceneCommand::rect(
        "wash",
        0,
        0,
        800,
        600,
        [value, value, value, (opacity * 255.0) as u8],
    ));
}

fn entrance(c: &mut Vec<SceneCommand>, ms: u32) {
    let a = ms.min(300);
    let width = a * 288 / 300;
    let height = a * 600 / 300;
    scaled(
        c,
        "title_p03",
        (0, 0, 289, 40),
        (604 - width as i32 / 2, 280, width + 1, 40),
        1.0,
    );
    scaled(
        c,
        "title_p03",
        (0, 40, 37, 600),
        (586, 300 - height as i32 / 2, 37, height),
        1.0,
    );
    sprite(
        c,
        "title_p03",
        (37, 40, 210, 210),
        (490, 190),
        a as f32 / 300.0,
    );
    if ms >= 300 {
        let offset = ((ms - 300) * 28 / 800) as i32;
        let alpha = (ms - 300) as f32 / 800.0;
        sprite(
            c,
            "title_p03",
            (37, 250, 130, 28),
            (512 + offset, 286),
            alpha,
        );
        sprite(
            c,
            "title_p03",
            (247, 40, 65, 600),
            (540, offset - 28),
            alpha,
        );
        sprite(
            c,
            "title_p03",
            (312, 40, 65, 600),
            (605, 28 - offset),
            alpha,
        );
    }
}

fn glint(c: &mut Vec<SceneCommand>, i: usize, opacity: f32) {
    // 4B629F..4B63A9: packed vertical atlas, destination and size per strip.
    let (x, y, sy, w, h) = [
        (250, 360, 0, 420, 65),
        (65, 28, 65, 340, 30),
        (10, 550, 95, 385, 45),
        (550, 70, 140, 250, 75),
        (15, 85, 215, 280, 70),
        (305, 160, 285, 489, 120),
        (510, 450, 405, 290, 70),
        (15, 280, 475, 315, 80),
    ][i];
    sprite(c, "title_p02", (0, sy, w, h), (x, y), opacity);
}

fn labels(
    c: &mut Vec<SceneCommand>,
    ms: u32,
    extra: bool,
    selected: Option<usize>,
    closing: Option<(usize, u32)>,
) {
    for (i, &(_, x, y, origin)) in ROWS.iter().enumerate() {
        let sy = i as i32 * 44;
        let mut opacity = if i == 3 && !extra { 128.0 / 255.0 } else { 1.0 };
        let mut left = x;
        if let Some((choice, time)) = closing {
            if time >= 800 {
                break;
            }
            if choice == i {
                let dx = time * 64 / 800;
                let dy = time * 18 / 800;
                scaled(
                    c,
                    "title_p00",
                    (0, sy, 226, 44),
                    (origin - dx as i32, y - dy as i32, 226 + 2 * dx, 44 + 2 * dy),
                    pulse(time, 800),
                );
                continue;
            }
            opacity *= 1.0 - time as f32 / 800.0;
        } else if ms < 1300 {
            let age = ms.saturating_sub(i as u32 * 126);
            opacity *= age.min(250) as f32 / 250.0;
            left += (age * 255 / 250 / 8).min(32) as i32 - 32;
        } else if selected == Some(i) {
            sprite(c, "title_p01", (0, sy, 124, 44), (x, y), 1.0);
            continue;
        }
        sprite(c, "title_p", (0, sy, 72, 44), (left, y), opacity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_rectangles_exclude_right_bottom_and_gaps() {
        for (i, (x, y)) in [(80, 282), (104, 338), (128, 398), (148, 458), (168, 516)]
            .into_iter()
            .enumerate()
        {
            assert_eq!(hit(x as f32, y as f32), Some(i));
            assert_eq!(hit((x + 72) as f32, y as f32), None);
            assert_eq!(hit(x as f32, (y + 44) as f32), None);
        }
        assert_eq!(step(None, true), 0);
        assert_eq!(step(None, false), 4);
        assert_eq!(step(Some(4), false), 0);
    }

    #[test]
    fn gallery_gate_uses_only_first_eight_second_bank_flags() {
        let mut cfg = Config::initial(Revision::E1);
        cfg.set_global(0, 19, true).unwrap();
        cfg.set_global(1, 8, true).unwrap();
        assert!(!unlocked(&cfg).unwrap());
        cfg.set_global(1, 7, true).unwrap();
        assert!(unlocked(&cfg).unwrap());
        assert!(unlocked(&Config::initial(Revision::E2)).is_err());
    }
}

#[test]
fn startup_blends_quantize_before_compositing() {
    assert_eq!(intro_alpha(9, 2500), 0.);
    assert_eq!(intro_alpha(10, 2500), 1. / 255.);
    assert_eq!(intro_alpha(1250, 2500), 127. / 255.);
    assert_eq!(intro_alpha(799, 800), 254. / 255.);
    assert_eq!(intro_alpha(800, 800), 1.);
}
