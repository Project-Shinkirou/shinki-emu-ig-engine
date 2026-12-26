//! E2 native startup and title. The host owns playback and secondary menus.
use crate::{Archive, render::surface};
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{path::Path, sync::Arc};
use system_epsilon::{
    save::Config,
    title::{Action, Menu, Phase},
};

const BLACK: [u8; 4] = [0, 0, 0, 255];
const WHITE: [u8; 4] = [255; 4];

type Frame = Arc<Vec<u8>>;

pub(crate) struct Title {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) gpu: Option<crate::render::gpu::Title>,
    menu: Menu,
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    previous: Option<(Phase, u32, Option<Action>)>,
    backdrop: Option<(Phase, u32)>,
    control: [bool; 2],
    selection_sound: bool,
    snow: Snow,
}

impl Title {
    pub(crate) fn with_config(root: &Path, config: Option<&Config>) -> Result<Self, String> {
        let menu = Menu::new(config).map_err(|e| format!("E2 title flags: {e}"))?;
        let mut archive = Archive::open_images(root, "system.dat")
            .map_err(|e| format!("E2 title system.dat: {e}"))?;
        let mut commands = Vec::with_capacity(18);
        let mut upload = |id: &str, name: &str, w, h| -> Result<(), String> {
            let frame = archive
                .entry(name.as_bytes())
                .and_then(|input| surface(input, w, h, false))
                .map_err(|e| format!("E2 title system.dat/{name}: {e}"))?;
            commands.push(SceneCommand::UploadTexture {
                resource_id: id.into(),
                frame,
            });
            Ok(())
        };
        upload("mark", "logo_01.bmp", 330, 220)?;
        upload("logo", "logo_02.bmp", 590, 560)?;
        upload("warning", "warning.bmp", 800, 600)?;
        upload("notice", "warningtext.bmp", 420, 204)?;
        upload("snow", "snow.bmp", 16, 16)?;
        if menu.ending() {
            upload("bg", "title_bg_ed.bmp", 800, 600)?;
            upload("buttons", "title_fonts_ed.bmp", 508, 356)?;
        } else {
            upload("bg", "title_bg.bmp", 800, 600)?;
            upload("buttons", "title_fonts.bmp", 508, 356)?;
            upload("out", "title.bmp", 800, 600)?;
        }
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: 800,
                height: 600,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: "epsilon-title".into(),
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            menu,
            cpu,
            #[cfg(not(target_arch = "wasm32"))]
            gpu: None,
            commands,
            previous: None,
            backdrop: None,
            control: [false; 2],
            selection_sound: false,
            snow: Snow::new(),
        })
    }

    pub(crate) fn resume(&mut self, root: &Path, config: &Config) -> Result<(), String> {
        if self.menu.reenter(config).map_err(|e| e.to_string())? {
            let mut replacement = Self::with_config(root, Some(config))?;
            replacement.menu.resume();
            #[cfg(not(target_arch = "wasm32"))]
            {
                replacement.gpu = self.gpu.take();
            }
            *self = replacement;
        }
        self.previous = None;
        self.backdrop = None;
        self.control = [false; 2];
        self.selection_sound = false;
        Ok(())
    }

    pub(crate) fn bgm(&self) -> Option<&'static str> {
        self.menu.bgm()
    }

    pub(crate) fn take_selection_sound(&mut self) -> bool {
        std::mem::take(&mut self.selection_sound)
    }

    pub(crate) fn tick(
        &mut self,
        elapsed_ms: u32,
        input: &[RuntimeEvent],
    ) -> Result<(Option<Frame>, Option<Action>), String> {
        let mut action = self.menu.advance(elapsed_ms);
        for event in input {
            match *event {
                RuntimeEvent::PointerMove { x, y } => self.menu.point(x, y),
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                } => {
                    self.selection_sound |= self.menu.confirm();
                }
                RuntimeEvent::Key {
                    code,
                    state: KeyState::Pressed | KeyState::Repeated,
                    ..
                } => match code {
                    KeyCode::ArrowUp | KeyCode::Numpad8 => self.menu.navigate(true),
                    KeyCode::ArrowDown | KeyCode::Numpad2 => self.menu.navigate(false),
                    KeyCode::ControlLeft => self.control[0] = true,
                    KeyCode::ControlRight => self.control[1] = true,
                    _ => {}
                },
                RuntimeEvent::Key {
                    code: KeyCode::ControlLeft,
                    state: KeyState::Released,
                    ..
                } => self.control[0] = false,
                RuntimeEvent::Key {
                    code: KeyCode::ControlRight,
                    state: KeyState::Released,
                    ..
                } => self.control[1] = false,
                RuntimeEvent::WindowFocused { focused: false } => self.control = [false; 2],
                RuntimeEvent::Wheel { delta_y, .. } if delta_y != 0.0 => {
                    self.menu.navigate(delta_y > 0.0)
                }
                _ => {}
            }
        }
        if self.control.contains(&true) {
            self.menu.fast_forward();
        }
        action = action.or_else(|| self.menu.advance(0));
        let phase = self.menu.phase();
        let hover = self.menu.hover();
        let time = match phase {
            Phase::Menu if hover.is_some() => self.menu.time().min(300),
            Phase::Menu | Phase::Warning | Phase::Dispatched => 0,
            _ => self.menu.time(),
        };
        let key = (phase, time, hover);
        let snow = match phase {
            Phase::Logo | Phase::Dispatched | Phase::White(Action::Exit) => false,
            p if p.startup() => true,
            _ => !self.menu.ending(),
        };
        let moved = self.snow.advance(elapsed_ms, snow);
        if self.previous == Some(key) && !moved {
            return Ok((None, action));
        }
        if let Some((old, t, _)) = self.previous
            && old.startup()
            && !phase.startup()
        {
            // 475719 captures the last displayed image, even when startup was skipped.
            self.backdrop = Some((old, t));
        }
        self.previous = Some(key);
        let c = &mut self.commands;
        c.push(SceneCommand::clear(BLACK));
        match phase {
            Phase::Logo
            | Phase::Dissolve
            | Phase::WarningIn
            | Phase::Warning
            | Phase::WarningOut => {
                startup(c, phase, time);
            }
            Phase::TitleIn => {
                if let Some((p, t)) = self.backdrop {
                    startup(c, p, t);
                }
                let alpha = time * 255 / 1000;
                full(c, "bg", alpha);
                buttons(c, &self.menu, None, alpha);
            }
            Phase::Menu => {
                full(c, "bg", 255);
                if let Some(a) = hover {
                    highlight(c, a, time, false);
                }
                buttons(c, &self.menu, None, 255);
            }
            Phase::Select(a) => {
                full(c, "bg", 255);
                highlight(c, a, time, true);
                buttons(c, &self.menu, Some(a), 255);
            }
            Phase::TitleOut(a) => {
                full(c, "bg", 255);
                buttons(c, &self.menu, Some(a), 255);
                let alpha = time * 255 / 1500;
                if self.menu.ending() {
                    white(c, alpha);
                } else {
                    full(c, "out", alpha);
                }
            }
            Phase::White(_) => {
                if !self.menu.ending() {
                    full(c, "out", 255);
                }
                white(
                    c,
                    if self.menu.ending() {
                        255
                    } else {
                        time * 255 / 2500
                    },
                );
            }
            Phase::Dispatched => match action {
                Some(Action::Start | Action::Exit) => c.push(SceneCommand::clear(WHITE)),
                Some(a) => {
                    full(c, "bg", 255);
                    buttons(c, &self.menu, Some(a), 255);
                }
                None => {
                    c.clear();
                    return Ok((None, None));
                }
            },
        }
        let layers = c.len();
        if snow {
            c.append(&mut self.snow.sprites);
        }
        let frame = self.cpu.capture_frame(c).map_err(|e| e.to_string())?;
        let pixels = Arc::new(frame.bytes);
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(gpu) = &mut self.gpu {
            gpu.capture(&pixels, c);
        }
        self.snow.sprites.extend(c.drain(layers..));
        c.clear();
        Ok((Some(pixels), action))
    }
}

fn sprite(c: &mut Vec<SceneCommand>, id: &str, source: RectI, destination: RectI, alpha: u32) {
    if alpha == 0 {
        return;
    }
    c.push(SceneCommand::Sprite {
        id: format!("{id}-{}", source.y),
        texture_id: id.into(),
        source: Some(source),
        destination,
        opacity: alpha as f32 / 255.0,
        blend: BlendMode::Alpha,
    });
}

fn full(c: &mut Vec<SceneCommand>, id: &str, alpha: u32) {
    let screen = RectI::new(0, 0, 800, 600);
    sprite(c, id, screen, screen, alpha);
}

fn white(c: &mut Vec<SceneCommand>, alpha: u32) {
    c.push(SceneCommand::rect(
        "white",
        0,
        0,
        800,
        600,
        [255, 255, 255, alpha as u8],
    ));
}

fn startup(c: &mut Vec<SceneCommand>, phase: Phase, time: u32) {
    if matches!(phase, Phase::Logo | Phase::Dissolve) {
        let t = if phase == Phase::Logo { time } else { 10_000 };
        let inset = 40 - t * 40 / 10_000;
        let alpha = (t * 254 / 5000).min(254);
        sprite(
            c,
            "logo",
            RectI::new(inset as i32, inset as i32, 590 - inset, 560 - inset),
            RectI::new(0, 40 + inset as i32, 590 - inset, 560 - inset),
            alpha,
        );
        sprite(
            c,
            "mark",
            RectI::new(0, 0, 330, 220),
            RectI::new(240, 170, 330, 220),
            alpha,
        );
        if phase == Phase::Dissolve {
            full(c, "warning", time * 255 / 5000);
        }
    } else {
        full(c, "warning", 255);
        let alpha = match phase {
            Phase::WarningIn => time * 255 / 2000,
            Phase::WarningOut => 255 - time * 255 / 1000,
            _ => 255,
        };
        sprite(
            c,
            "notice",
            RectI::new(0, 0, 420, 204),
            RectI::new(190, 198, 420, 204),
            alpha,
        );
    }
}

fn buttons(c: &mut Vec<SceneCommand>, menu: &Menu, selected: Option<Action>, alpha: u32) {
    for a in Action::ALL {
        if selected == Some(a) {
            continue;
        }
        let row = a as i32 - 1;
        let (inset, height) = if matches!(menu.phase(), Phase::Select(_)) {
            (0, 71)
        } else {
            (15, 40)
        };
        let opacity = if !menu.enabled(a) {
            if alpha == 255 { 128 } else { alpha / 2 }
        } else if menu.phase() == Phase::TitleIn {
            alpha.saturating_sub(1)
        } else {
            alpha
        };
        sprite(
            c,
            "buttons",
            RectI::new(0, row * 71 + inset, 252, height),
            RectI::new(279, 360 + row * 40 + inset, 252, height),
            opacity,
        );
    }
}

fn highlight(c: &mut Vec<SceneCommand>, action: Action, time: u32, selecting: bool) {
    let row = action as i32 - 1;
    let (w, h, alpha) = if selecting {
        (
            166 + 64 * time / 500,
            35 + 18 * time / 500,
            255 - 255 * time / 500,
        )
    } else if time < 300 {
        (95 + 32 * time / 300, 25 + 10 * time / 300, 254 * time / 300)
    } else {
        sprite(
            c,
            "buttons",
            RectI::new(252, row * 71, 254, 71),
            RectI::new(273, 360 + row * 40, 254, 71),
            255,
        );
        return;
    };
    let dest = RectI::new(400 - w as i32, 395 + row * 40 - h as i32, 2 * w, 2 * h);
    sprite(
        c,
        "buttons",
        RectI::new(252, row * 71, 254, 71),
        dest,
        alpha,
    );
    if selecting {
        sprite(c, "buttons", RectI::new(0, row * 71, 252, 71), dest, alpha);
    }
}

// 43c04a initializes 64 slots per bank, even though 45ef20 only advances
// the first 32, 32 and 4. The unused slots still consume CRT random draws.
struct Snow {
    random: u32,
    clock: u32,
    elapsed: u32,
    flakes: [Flake; 68],
    sprites: Vec<SceneCommand>,
}

#[derive(Clone, Copy, Default)]
struct Flake {
    x: i32,
    y: i32,
    dx: i32,
    dy: i32,
}

impl Snow {
    fn new() -> Self {
        // Native timeGetTime is multiplied into each CRT rand result. Only
        // the decorative phase depends on the host clock; motion uses ticks.
        let clock = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u32;
        let mut snow = Self {
            random: 1,
            clock,
            elapsed: 0,
            flakes: [Flake::default(); 68],
            sprites: Vec::with_capacity(68),
        };
        for (bank, (size, alpha, count)) in [(8, 160, 32), (12, 200, 32), (16, 240, 4)]
            .into_iter()
            .enumerate()
        {
            for i in 0..64u32 {
                let x = (snow.roll().wrapping_mul(i) % 800) as i32;
                let y = (snow.roll().wrapping_mul(i) % 600) as i32;
                let dx = (snow.roll() % 3) as i32 - 1;
                let dy = (snow.roll() % if bank == 0 { 2 } else { 3 }) as i32
                    + if bank == 2 { 3 } else { 2 };
                if i >= count {
                    continue;
                }
                snow.flakes[snow.sprites.len()] = Flake { x, y, dx, dy };
                snow.sprites.push(SceneCommand::Sprite {
                    id: format!("snow-{bank}-{i}"),
                    texture_id: "snow".into(),
                    source: Some(RectI::new(0, 0, 16, 16)),
                    destination: RectI::new(if bank == 2 { 0 } else { x }, y, size, size),
                    opacity: alpha as f32 / 255.0,
                    blend: BlendMode::Alpha,
                });
            }
        }
        snow
    }

    fn roll(&mut self) -> u32 {
        self.random = self.random.wrapping_mul(0x343fd).wrapping_add(0x269ec3);
        ((self.random >> 16) & 0x7fff).wrapping_mul(self.clock)
    }

    fn advance(&mut self, ms: u32, visible: bool) -> bool {
        self.clock = self.clock.wrapping_add(ms);
        self.elapsed = self.elapsed.saturating_add(ms);
        if !visible || self.elapsed <= 20 {
            return false;
        }
        self.elapsed = 0;
        for i in 0..self.flakes.len() {
            let mut f = self.flakes[i];
            let bank = i / 32;
            let size = 8 + bank as i32 * 4;
            if bank == 2 {
                f.x += f.dx;
            }
            f.y += f.dy;
            if !(0..=800 - size).contains(&f.x) || f.y > 600 - size {
                f.x = (self.roll() % 801) as i32;
                f.y = if bank == 2 { 16 } else { 0 };
                f.dx = (self.roll() % 3) as i32 - 1;
                f.dy = (self.roll() % if bank == 0 { 2 } else { 3 }) as i32 + 1;
            }
            self.flakes[i] = f;
            if let SceneCommand::Sprite { destination, .. } = &mut self.sprites[i] {
                // 45f39f reads the separate, zeroed i16 X bank for large flakes.
                if bank != 2 {
                    destination.x = f.x;
                }
                destination.y = f.y;
            }
        }
        true
    }
}
