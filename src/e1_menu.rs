//! E1 state 36h. The caller retains the suspended inference state and handles
//! the destination screen (Exit opens its confirmation dialog, not shutdown).
use crate::render::image_asset;
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand, TextureFrame,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{path::Path, sync::Arc};

type Frame = Arc<Vec<u8>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Config,
    Backlog,
    Load,
    Save,
    Exit,
    Close,
}

// 4B2407 SetRect: all six share exclusive right edge 777. The highlighted
// glyphs are not aligned to the hit boxes (4B24B8..4B25DC).
struct Row {
    action: Action,
    hit: (i32, i32, i32),
    glyph: (i32, u32, u32, i32, i32),
}

const ROWS: [Row; 6] = [
    Row {
        action: Action::Config,
        hit: (718, 208, 226),
        glyph: (0, 98, 46, 700, 194),
    },
    Row {
        action: Action::Backlog,
        hit: (692, 247, 264),
        glyph: (46, 120, 52, 674, 230),
    },
    Row {
        action: Action::Load,
        hit: (733, 287, 302),
        glyph: (98, 80, 50, 714, 270),
    },
    Row {
        action: Action::Save,
        hit: (731, 329, 344),
        glyph: (148, 80, 48, 714, 312),
    },
    Row {
        action: Action::Exit,
        hit: (742, 368, 383),
        glyph: (196, 70, 48, 724, 350),
    },
    Row {
        action: Action::Close,
        hit: (727, 408, 423),
        glyph: (244, 84, 50, 710, 390),
    },
];

fn hit(x: f32, y: f32) -> Option<usize> {
    ROWS.iter().position(|row| {
        let (left, top, bottom) = row.hit;
        (left as f32..777.0).contains(&x) && (top as f32..bottom as f32).contains(&y)
    })
}

// 4B382A/4B38A8: arrows and wheel cycle only the five destinations.
fn step(row: Option<usize>, up: bool) -> usize {
    match (row, up) {
        (None, true) => 0,
        (None, false) | (Some(0), true) => 4,
        (Some(i), true) => i - 1,
        (Some(i), false) if i < 4 => i + 1,
        _ => 0,
    }
}

fn load(root: &Path, id: &str, min_width: u32, min_height: u32) -> Result<TextureFrame, String> {
    let name = format!("system/sys_m_{id}.bmp");
    let frame = image_asset(root, &name, None).map_err(|e| format!("E1 menu {name}: {e}"))?;
    if frame.width < min_width || frame.height < min_height {
        return Err(format!("undersized E1 menu asset {name}"));
    }
    Ok(frame)
}

fn sprite(commands: &mut Vec<SceneCommand>, id: &str, src: RectI, x: i32, y: i32, opacity: f32) {
    commands.push(SceneCommand::Sprite {
        id: format!("menu-{id}-{}", commands.len()),
        texture_id: id.into(),
        source: Some(src),
        destination: RectI::new(x, y, src.width, src.height),
        opacity,
        blend: BlendMode::Alpha,
    });
}

// 300 ms backdrop, 200 ms left caption, then six 100 ms labels.
// The next label starts when the previous underline has moved 128/200 px.
const STAGGER: u32 = 65;
const OPEN: u32 = 500 + STAGGER * 5 + 100;
const CLOSE: u32 = 500;
const HOVER: u32 = 150;

pub(crate) struct Menu {
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    elapsed: u32,
    selected: Option<usize>,
    hover: u32,
    closing: bool,
}

impl Menu {
    pub(crate) fn new(root: &Path, previous: Frame) -> Result<Self, String> {
        let base = load(root, "base", 800, 600)?;
        let moji = load(root, "moji", 140, 600)?;
        let parts = load(root, "p02", 390, 297)?;
        let previous = TextureFrame::from_vec(800, 600, Arc::unwrap_or_clone(previous))
            .map_err(|e| e.to_string())?;
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: 800,
                height: 600,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: "epsilon-menu".into(),
            })
            .map_err(|e| e.to_string())?;
        let mut commands = Vec::with_capacity(21);
        for (id, frame) in [
            ("previous", previous),
            ("base", base),
            ("moji", moji),
            ("p02", parts),
        ] {
            commands.push(SceneCommand::UploadTexture {
                resource_id: id.into(),
                frame,
            });
        }
        Ok(Self {
            cpu,
            commands,
            elapsed: 0,
            selected: None,
            hover: 0,
            closing: false,
        })
    }

    pub(crate) fn tick(
        &mut self,
        delta_ms: u32,
        input: &[RuntimeEvent],
    ) -> Result<(Option<Frame>, Option<Action>), String> {
        let old = (self.elapsed, self.selected, self.hover);
        let duration = if self.closing { CLOSE } else { OPEN };
        self.elapsed = self.elapsed.saturating_add(delta_ms).min(duration);
        let mut action = None;
        if self.closing {
            if self.elapsed == CLOSE {
                action = Some(Action::Close);
            }
        } else {
            if self.elapsed == OPEN && self.selected.is_some() {
                self.hover = self.hover.saturating_add(delta_ms).min(HOVER);
            }
            for event in input {
                let before = self.selected;
                match *event {
                    RuntimeEvent::PointerMove { x, y } => self.selected = hit(x, y),
                    _ if self.elapsed < OPEN => continue,
                    RuntimeEvent::Wheel { delta_y, .. } if delta_y != 0.0 => {
                        self.selected = Some(step(self.selected, delta_y > 0.0));
                    }
                    RuntimeEvent::Key {
                        code: KeyCode::ArrowUp | KeyCode::Numpad8,
                        state: KeyState::Pressed,
                        ..
                    } => {
                        self.selected = Some(step(self.selected, true));
                    }
                    RuntimeEvent::Key {
                        code: KeyCode::ArrowDown | KeyCode::Numpad2,
                        state: KeyState::Pressed,
                        ..
                    } => {
                        self.selected = Some(step(self.selected, false));
                    }
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Primary,
                        state: KeyState::Pressed,
                    }
                    | RuntimeEvent::Key {
                        code: KeyCode::Enter | KeyCode::NumpadEnter,
                        state: KeyState::Pressed,
                        ..
                    } => {
                        action = self.selected.map(|i| ROWS[i].action);
                    }
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Secondary,
                        state: KeyState::Pressed,
                    }
                    | RuntimeEvent::Key {
                        code: KeyCode::Escape,
                        state: KeyState::Pressed,
                        ..
                    } => {
                        action = Some(Action::Close);
                    }
                    _ => continue,
                }
                if before != self.selected {
                    self.hover = 0;
                }
                if action.is_some() {
                    break;
                }
            }
            if action == Some(Action::Close) {
                self.closing = true;
                self.elapsed = 0;
                self.selected = None;
                action = None;
            }
        }
        if self.commands.is_empty() && old == (self.elapsed, self.selected, self.hover) {
            return Ok((None, action));
        }
        Ok((Some(self.draw()?), action))
    }

    fn draw(&mut self) -> Result<Frame, String> {
        let commands = &mut self.commands;
        let t = if self.closing { OPEN } else { self.elapsed };
        let screen = RectI::new(0, 0, 800, 600);
        sprite(commands, "previous", screen, 0, 0, 1.0);
        sprite(commands, "base", screen, 0, 0, t.min(300) as f32 / 300.0);
        if t > 300 {
            let k = (t - 300).min(200) * 254 / 200;
            let w = if t >= 500 { 140 } else { k * 134 / 256 };
            if w > 0 {
                let alpha = if t >= 500 {
                    1.0
                } else {
                    (k * k / 256) as f32 / 255.0
                };
                sprite(
                    commands,
                    "moji",
                    RectI::new(140 - w as i32, 0, w, 600),
                    0,
                    0,
                    alpha,
                );
            }
        }
        for i in 0..6 {
            let time = t.saturating_sub(500 + i * STAGGER);
            if time == 0 {
                break;
            }
            let k = time.min(100) * 255 / 100;
            let y = i as i32 * 40;
            let alpha = k as f32 / 255.0;
            let label = if k == 255 {
                690
            } else {
                712 - (22 * k / 256) as i32
            };
            let line = if k == 255 {
                410
            } else {
                610 - (200 * k / 256) as i32
            };
            sprite(
                commands,
                "p02",
                RectI::new(155, y, 87, 40),
                label,
                190 + y,
                alpha,
            );
            sprite(
                commands,
                "p02",
                RectI::new(0, 294, 390, 3),
                line,
                225 + y,
                alpha,
            );
        }
        if let Some(i) = self.selected.filter(|_| t == OPEN) {
            let y = i as i32 * 40;
            let alpha = self.hover as f32 / HOVER as f32;
            let x = 492 - (12 * self.hover / HOVER) as i32;
            sprite(
                commands,
                "p02",
                RectI::new(0, y, 155, 40),
                x,
                190 + y,
                alpha,
            );
            let (sy, w, h, dx, dy) = ROWS[i].glyph;
            sprite(commands, "p02", RectI::new(242, sy, w, h), dx, dy, alpha);
        }
        if self.closing {
            sprite(
                commands,
                "previous",
                screen,
                0,
                0,
                self.elapsed as f32 / CLOSE as f32,
            );
        }
        let frame = self
            .cpu
            .capture_frame(commands)
            .map_err(|e| e.to_string())?;
        commands.clear();
        Ok(Arc::new(frame.bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inference_hit_regions_exclude_gaps_and_edges() {
        for (x, y, action) in [
            (718., 208., Action::Config),
            (692., 263., Action::Backlog),
            (733., 287., Action::Load),
            (731., 343., Action::Save),
            (742., 368., Action::Exit),
            (776., 422., Action::Close),
        ] {
            assert_eq!(hit(x, y).map(|i| ROWS[i].action), Some(action));
        }
        for (x, y) in [(777., 215.), (732., 290.), (750., 344.), (750., 423.)] {
            assert_eq!(hit(x, y), None);
        }
    }

    #[test]
    fn arrows_skip_pointer_only_close() {
        assert_eq!(step(None, true), 0);
        assert_eq!(step(None, false), 4);
        assert_eq!(step(Some(0), true), 4);
        assert_eq!(step(Some(4), false), 0);
        assert_eq!(step(Some(5), true), 4);
        assert_eq!(step(Some(5), false), 0);
    }
}
