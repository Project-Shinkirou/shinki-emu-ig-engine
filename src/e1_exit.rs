//! E1 system menu state 0A: choose a destination, then confirm it.
use crate::render::image_asset;
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand, TextureFrame,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{path::Path, sync::Arc};

type Frame = Arc<Vec<u8>>;
const FADE: u32 = 300;
const LEAVE: u32 = 500;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Panel {
    Choice,
    Title,
    Quit,
}

// SetRect at 4AE659..4AE6E5. Each hit box is also the sprite destination.
struct Button {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    sx: i32,
    sy: i32,
    pressed_y: i32,
}

impl Button {
    const fn new(
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        sx: i32,
        sy: i32,
        pressed_y: i32,
    ) -> Self {
        Self {
            x,
            y,
            width,
            height,
            sx,
            sy,
            pressed_y,
        }
    }
}

const CHOICE: [Button; 3] = [
    Button::new(292, 237, 234, 46, 370, 190, 282),
    Button::new(292, 302, 234, 46, 370, 236, 328),
    Button::new(500, 358, 76, 34, 708, 190, 224),
];
const CONFIRM: [Button; 2] = [
    Button::new(298, 320, 104, 44, 604, 190, 278),
    Button::new(428, 320, 104, 44, 604, 234, 322),
];

impl Panel {
    fn buttons(self) -> &'static [Button] {
        match self {
            Self::Choice => &CHOICE,
            Self::Title | Self::Quit => &CONFIRM,
        }
    }

    fn hit(self, x: f32, y: f32) -> Option<usize> {
        self.buttons().iter().position(|b| {
            (b.x as f32..b.x as f32 + b.width as f32).contains(&x)
                && (b.y as f32..b.y as f32 + b.height as f32).contains(&y)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Dim,
    Enter,
    Ready,
    Leave(usize),
    Restore,
    Done,
}

struct Dialog {
    panel: Panel,
    phase: Phase,
    elapsed: u32,
    hover: Option<usize>,
    pointer: Option<(f32, f32)>,
    direct: bool,
}

impl Dialog {
    fn new() -> Self {
        Self {
            panel: Panel::Choice,
            direct: false,
            phase: Phase::Dim,
            elapsed: 0,
            hover: None,
            pointer: None,
        }
    }

    fn advance(&mut self, mut ms: u32) {
        loop {
            let duration = match self.phase {
                Phase::Ready | Phase::Done => return,
                Phase::Leave(_) => LEAVE,
                _ => FADE,
            };
            let left = duration - self.elapsed;
            if ms < left {
                self.elapsed += ms;
                return;
            }
            ms -= left;
            self.elapsed = 0;
            self.phase = match self.phase {
                Phase::Dim => Phase::Enter,
                Phase::Enter => {
                    self.hover = self.pointer.and_then(|(x, y)| self.panel.hit(x, y));
                    Phase::Ready
                }
                Phase::Leave(i) => match (self.panel, i) {
                    (Panel::Choice, 2) => Phase::Restore,
                    (Panel::Title, 1) if self.direct => {
                        self.panel = Panel::Choice;
                        Phase::Restore
                    }
                    (Panel::Title | Panel::Quit, 0) => Phase::Done,
                    (panel, i) => {
                        // 4B071D: cancelling confirmation reopens the chooser.
                        self.panel = match (panel, i) {
                            (Panel::Choice, 0) => Panel::Title,
                            (Panel::Choice, 1) => Panel::Quit,
                            _ => Panel::Choice,
                        };
                        Phase::Enter
                    }
                },
                Phase::Restore => Phase::Done,
                Phase::Ready | Phase::Done => unreachable!(),
            };
        }
    }

    fn update(&mut self, ms: u32, input: &[RuntimeEvent]) {
        self.advance(ms);
        for event in input {
            if let RuntimeEvent::PointerMove { x, y } = *event {
                self.pointer = Some((x, y));
                self.hover = self.panel.hit(x, y);
                continue;
            }
            if self.phase != Phase::Ready {
                continue;
            }
            let selected = match *event {
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                } => self.hover,
                RuntimeEvent::PointerButton {
                    button: PointerButton::Secondary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Escape,
                    state: KeyState::Pressed,
                    ..
                } => Some(self.panel.buttons().len() - 1),
                _ => None,
            };
            if let Some(i) = selected {
                self.phase = Phase::Leave(i);
            }
        }
    }

    fn result(&self) -> Option<bool> {
        (self.phase == Phase::Done).then_some(self.panel == Panel::Quit)
    }
}

pub(crate) struct Menu {
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    dialog: Dialog,
}

impl Menu {
    pub(crate) fn new(root: &Path, previous: Frame) -> Result<Self, String> {
        Self::load(root, previous, "system/EXIT_P.bmp")
    }

    // 4AEB80: the replay flag selects both the alternate sheet and state 0E.
    pub(crate) fn new_replay(root: &Path, previous: Frame) -> Result<Self, String> {
        Self::load(root, previous, "system/EXIT_P01.bmp")
    }

    // 47CCD0 asks only whether to leave replay. Use the in-game confirmation
    // sheet rather than opening a platform MessageBox on the host.
    pub(crate) fn confirm_replay(root: &Path, previous: Frame) -> Result<Self, String> {
        let mut menu = Self::new_replay(root, previous)?;
        menu.dialog.panel = Panel::Title;
        menu.dialog.direct = true;
        Ok(menu)
    }

    fn load(root: &Path, previous: Frame, name: &str) -> Result<Self, String> {
        let sheet = image_asset(root, name, Some((785, 380)))
            .map_err(|e| format!("E1 exit {name}: {e}"))?;
        let previous = TextureFrame::from_vec(800, 600, Arc::unwrap_or_clone(previous))
            .map_err(|e| e.to_string())?;
        let black = TextureFrame::from_vec(1, 1, vec![0, 0, 0, 255]).map_err(|e| e.to_string())?;
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: 800,
                height: 600,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: "epsilon-exit".into(),
            })
            .map_err(|e| e.to_string())?;
        let mut commands = Vec::with_capacity(7);
        for (id, frame) in [("previous", previous), ("black", black), ("sheet", sheet)] {
            commands.push(SceneCommand::UploadTexture {
                resource_id: id.into(),
                frame,
            });
        }
        Ok(Self {
            cpu,
            commands,
            dialog: Dialog::new(),
        })
    }

    /// Distinguishes confirmed title (replay: scene selection) from dismissal.
    pub(crate) fn return_to_title(&self) -> bool {
        self.dialog.phase == Phase::Done && self.dialog.panel == Panel::Title
    }

    /// None waits; true requests process exit; false returns to the caller,
    /// which checks return_to_title before resuming the suspended state.
    pub(crate) fn tick(
        &mut self,
        delta_ms: u32,
        input: &[RuntimeEvent],
    ) -> Result<(Option<Frame>, Option<bool>), String> {
        let d = &mut self.dialog;
        let old = (d.phase, d.panel, d.elapsed, d.hover);
        d.update(delta_ms, input);
        let result = d.result();
        if self.commands.is_empty() && old == (d.phase, d.panel, d.elapsed, d.hover) {
            return Ok((None, result));
        }
        let mut sprite = |id: &str, texture: &str, source, destination, opacity| {
            self.commands.push(SceneCommand::Sprite {
                id: id.into(),
                texture_id: texture.into(),
                source,
                destination,
                opacity,
                blend: BlendMode::Alpha,
            });
        };
        let screen = RectI::new(0, 0, 800, 600);
        sprite("background", "previous", None, screen, 1.0);
        let t = d.elapsed as f32 / FADE as f32;
        let dim = match d.phase {
            Phase::Dim => t,
            Phase::Restore => 1.0 - t,
            Phase::Done if d.panel == Panel::Choice => 0.0,
            _ => 1.0,
        };
        sprite("dim", "black", None, screen, dim * (128.0 / 255.0));
        if matches!(d.phase, Phase::Enter | Phase::Ready | Phase::Leave(_)) {
            let (sx, sy) = match d.panel {
                Panel::Choice => (370, 0),
                Panel::Title => (0, 0),
                Panel::Quit => (0, 190),
            };
            // 4AEF90, 4AF5BF: quadratic entrance, sine displacement on exit.
            let (dy, alpha) = match d.phase {
                Phase::Enter => {
                    let a = 255 * d.elapsed / FADE;
                    ((34 * a / 256) as i32 - 34, (a * a / 256) as f32 / 255.0)
                }
                Phase::Leave(_) => {
                    let angle = (45 * d.elapsed / FADE) as f32;
                    (
                        (angle.to_radians().sin() * 34.0) as i32,
                        1.0 - d.elapsed as f32 / LEAVE as f32,
                    )
                }
                _ => (0, 1.0),
            };
            sprite(
                "panel",
                "sheet",
                Some(RectI::new(sx, sy, 370, 190)),
                RectI::new(216, 214 + dy, 370, 190),
                alpha,
            );
            let highlight = match d.phase {
                Phase::Ready => d.hover.map(|i| (i, false, 1.0)),
                Phase::Leave(i) => {
                    let angle = (180 * d.elapsed / 150).min(180) as f32;
                    Some((i, true, angle.to_radians().sin().max(0.0) * (128.0 / 255.0)))
                }
                _ => None,
            };
            if let Some((i, pressed, opacity)) = highlight.filter(|v| v.2 > 0.0) {
                let b = &d.panel.buttons()[i];
                let y = if pressed { b.pressed_y } else { b.sy };
                sprite(
                    "button",
                    "sheet",
                    Some(RectI::new(b.sx, y, b.width, b.height)),
                    RectI::new(b.x, b.y + dy, b.width, b.height),
                    opacity,
                );
            }
        }
        let frame = self
            .cpu
            .capture_frame(&self.commands)
            .map_err(|e| e.to_string())?;
        self.commands.clear();
        Ok((Some(Arc::new(frame.bytes)), result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(x: f32, y: f32) -> [RuntimeEvent; 2] {
        [
            RuntimeEvent::PointerMove { x, y },
            RuntimeEvent::PointerButton {
                button: PointerButton::Primary,
                state: KeyState::Pressed,
            },
        ]
    }

    #[test]
    #[ignore = "requires E1 replay confirmation sheet"]
    fn local_samples_replay_confirmation_has_no_quit_or_chooser() {
        let root =
            std::path::PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap()).join("壳之少女");
        for (x, confirmed) in [(300., true), (430., false)] {
            let mut menu = Menu::confirm_replay(&root, Arc::new(vec![0; 800 * 600 * 4])).unwrap();
            menu.tick(600, &click(x, 330.)).unwrap();
            assert_eq!(menu.tick(800, &[]).unwrap().1, Some(false));
            assert_eq!(menu.return_to_title(), confirmed);
        }
    }

    #[test]
    fn only_confirmed_quit_exits() {
        for (y, panel, exit) in [(237., Panel::Title, false), (347., Panel::Quit, true)] {
            let mut d = Dialog::new();
            d.update(600, &click(525., y));
            d.update(799, &click(300., 335.));
            d.update(1, &[]);
            assert_eq!((d.panel, d.phase), (panel, Phase::Ready));
            d.update(0, &click(402., 335.));
            assert_eq!(d.phase, Phase::Ready);
            d.update(0, &click(401., 335.));
            d.update(499, &[]);
            assert_eq!(d.result(), None);
            d.update(1, &[]);
            assert_eq!(d.result(), Some(exit));
            assert_eq!(d.panel, panel);
        }
    }

    #[test]
    fn cancel_confirmation_then_restore_suspended_state() {
        let mut d = Dialog::new();
        d.update(600, &click(300., 302.));
        d.update(800, &click(428., 320.));
        d.update(800, &[]);
        assert_eq!((d.panel, d.phase), (Panel::Choice, Phase::Ready));
        d.update(0, &click(510., 358.));
        d.update(799, &[]);
        assert_eq!(d.result(), None);
        d.update(1, &[]);
        assert_eq!((d.result(), d.panel), (Some(false), Panel::Choice));
    }
}
