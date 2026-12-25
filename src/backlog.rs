//! E2 mode 06. The menu owns a snapshot; replay never advances dialogue or
//! commits text. Native fades blend with the previous stage (not a menu asset).
use crate::{
    Archive,
    render::{Text, surface},
};
use encoding_rs::{Encoding, GB18030, GBK};
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand, TextureFrame,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{path::Path, sync::Arc};
use system_epsilon::{
    backlog::{PAGE, PITCH, Target, View, layout},
    history::History,
};

type Frame = Arc<Vec<u8>>;

pub(crate) struct Menu {
    history: History,
    view: View,
    encoding: &'static Encoding,
    cpu: HeadlessRenderer,
    text: Text,
    commands: Vec<SceneCommand>,
    previous: Option<View>,
    pointer_y: i32,
    drag: Option<(i32, View)>,
    voice: Option<Vec<u8>>,
    background: bool,
    opening_ms: u32,
    closing_ms: Option<u32>,
}

impl Menu {
    pub(crate) fn new(
        root: &Path,
        history: &History,
        encoding: &'static Encoding,
    ) -> Result<Self, String> {
        let view = View::new(history)?;
        let mut archive = Archive::open_images(root, "system.dat").map_err(|e| e.to_string())?;
        let mut commands = Vec::with_capacity(64);
        for (id, name, w, h) in [
            ("base", "backlog_base.bmp", 800, 600),
            ("parts", "backlog_p.bmp", 83, 502),
            ("hover", "backlog_w.bmp", 736, 140),
        ] {
            let frame = archive
                .entry(name.as_bytes())
                .and_then(|file| surface(file, w, h, false))
                .map_err(|e| format!("E2 backlog system.dat/{name}: {e}"))?;
            commands.push(SceneCommand::UploadTexture {
                resource_id: id.into(),
                frame,
            });
        }
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: 800,
                height: 600,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: "epsilon-backlog".into(),
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            history: history.clone(),
            view,
            encoding,
            cpu,
            commands,
            text: Text::new(encoding == GBK || encoding == GB18030)?,
            previous: None,
            pointer_y: 0,
            drag: None,
            voice: None,
            background: false,
            opening_ms: 0,
            closing_ms: None,
        })
    }

    /// Supply the last presented dialogue frame before the first tick.
    pub(crate) fn set_background(&mut self, frame: Frame) -> Result<(), String> {
        let frame = TextureFrame::from_vec(800, 600, Arc::unwrap_or_clone(frame))
            .map_err(|e| e.to_string())?;
        self.commands.push(SceneCommand::UploadTexture {
            resource_id: "stage".into(),
            frame,
        });
        self.background = true;
        self.opening_ms = 1000;
        Ok(())
    }

    pub(crate) fn take_voice(&mut self) -> Option<Vec<u8>> {
        self.voice.take()
    }

    fn activate(&mut self) -> bool {
        match self.view.hover() {
            Some(Target::Row(i)) => {
                if let Some([_, _, voice]) = self.history.entries().nth(self.view.first() + i)
                    && !voice.is_empty()
                {
                    self.voice = Some(voice.strip_suffix(b".ogg").unwrap_or(voice).to_vec());
                }
            }
            Some(Target::Up) => self.view.scroll(-1),
            Some(Target::Down) => self.view.scroll(1),
            Some(Target::Track) => {
                self.drag = self.view.thumb().map(|_| (self.pointer_y, self.view))
            }
            Some(Target::Exit) => return true,
            None => {}
        }
        false
    }

    pub(crate) fn tick(
        &mut self,
        elapsed_ms: u32,
        input: &[RuntimeEvent],
    ) -> Result<(Option<Frame>, bool), String> {
        // 4092A0 and 40A440: 255 * elapsed / 1000 on entry and / 500 on exit.
        let transitioning = self.opening_ms != 0 || self.closing_ms.is_some();
        self.opening_ms = self.opening_ms.saturating_sub(elapsed_ms);
        if let Some(ms) = &mut self.closing_ms {
            *ms = ms.saturating_add(elapsed_ms);
            if *ms >= 500 {
                return Ok((None, true));
            }
        }
        for event in input {
            if self.closing_ms.is_some() {
                break;
            }
            if self.opening_ms != 0 {
                if matches!(
                    event,
                    RuntimeEvent::PointerButton {
                        state: KeyState::Pressed,
                        ..
                    } | RuntimeEvent::Key {
                        state: KeyState::Pressed,
                        ..
                    }
                ) {
                    self.opening_ms = 0;
                    break;
                }
                if !matches!(event, RuntimeEvent::PointerMove { .. }) {
                    continue;
                }
            }
            match *event {
                RuntimeEvent::PointerMove { x, y } => {
                    self.pointer_y = y.clamp(0., 599.) as i32;
                    if let Some((start, initial)) = self.drag {
                        self.view = initial;
                        if start != self.pointer_y
                            && let Some(top) = initial.thumb()
                        {
                            self.view.drag(top + self.pointer_y - start);
                        }
                    } else {
                        self.view.point(x, y);
                    }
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
                    self.closing_ms = Some(0);
                }
                RuntimeEvent::WindowFocused { focused: false }
                | RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Released,
                } => self.drag = None,
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                } => {
                    if self.activate() {
                        self.closing_ms = Some(0);
                    }
                }
                RuntimeEvent::Key {
                    code,
                    state: KeyState::Pressed | KeyState::Repeated,
                    ..
                } => match code {
                    KeyCode::ArrowUp | KeyCode::Numpad8 => self.view.navigate(false),
                    KeyCode::ArrowDown | KeyCode::Numpad2 => self.view.navigate(true),
                    KeyCode::PageUp => self.view.scroll(-(PAGE as isize)),
                    KeyCode::PageDown => self.view.scroll(PAGE as isize),
                    _ => {}
                },
                RuntimeEvent::Wheel { delta_y, .. } if delta_y != 0. => {
                    self.view.scroll(if delta_y < 0. { -1 } else { 1 });
                }
                _ => {}
            }
        }
        if self.closing_ms.is_some() && !self.background {
            return Ok((None, true));
        }
        if !transitioning && self.previous == Some(self.view) {
            return Ok((None, false));
        }
        let hover = self.view.hover();
        let c = &mut self.commands;
        c.push(SceneCommand::clear([0, 0, 0, 255]));
        sprite(c, "base", RectI::new(0, 0, 800, 600), 0, 0);
        let mut runs = Vec::with_capacity(16);
        for (i, entry) in self
            .history
            .entries()
            .skip(self.view.first())
            .take(PAGE)
            .enumerate()
        {
            if hover == Some(Target::Row(i)) && !entry[2].is_empty() {
                sprite(
                    c,
                    "hover",
                    RectI::new(0, 0, 724, 140),
                    4,
                    8 + i as i32 * PITCH,
                );
            }
            layout(i, entry, &mut runs)?;
        }
        let mut regions = Vec::with_capacity(runs.len());
        for run in runs {
            if crate::render::blank_line(run.bytes, self.encoding) {
                continue;
            }
            let mut region =
                self.text
                    .region(run.bytes, self.encoding, RectI::new(run.x, run.y, 800, 36))?;
            region.request.key = format!("backlog-{}-{}", self.view.first(), regions.len());
            region.request.constraint.font_size = f32::from(run.size);
            region.request.constraint.line_height = f32::from(run.size);
            region.rgba = run.color;
            regions.push(region);
        }
        if regions.is_empty() {
            c.extend(self.text.scene.clear());
        } else {
            let frame = self
                .text
                .scene
                .frame_parts(&regions, 1.)
                .map_err(|e| e.to_string())?;
            c.extend(frame.lifecycle);
            for layer in frame.layouts {
                c.extend(layer.commands);
            }
        }
        let mut part = |sx, sy, w, h, x, y| sprite(c, "parts", RectI::new(sx, sy, w, h), x, y);
        if hover == Some(Target::Exit) {
            part(18, 250, 65, 30, 735, 10);
        } else {
            part(18, 30, 52, 19, 742, 15);
        }
        part(0, 0, 18, 502, 766, 66);
        if let Some(y) = self.view.thumb() {
            part(
                if hover == Some(Target::Track) { 46 } else { 18 },
                0,
                28,
                30,
                761,
                y,
            );
        }
        part(
            18,
            if hover == Some(Target::Up) { 100 } else { 50 },
            56,
            50,
            744,
            30,
        );
        part(
            18,
            if hover == Some(Target::Down) {
                200
            } else {
                150
            },
            56,
            50,
            744,
            550,
        );
        let alpha = match self.closing_ms {
            Some(ms) => ms * 255 / 500,
            None => 255 - (1000 - self.opening_ms) * 255 / 1000,
        };
        if alpha != 0 {
            c.push(SceneCommand::Sprite {
                id: "backlog-fade".into(),
                texture_id: "stage".into(),
                source: None,
                destination: RectI::new(0, 0, 800, 600),
                opacity: alpha as f32 / 255.,
                blend: BlendMode::Alpha,
            });
        }
        let frame = self.cpu.capture_frame(c).map_err(|e| e.to_string())?;
        c.clear();
        self.previous = Some(self.view);
        Ok((Some(Arc::new(frame.bytes)), false))
    }
}

fn sprite(c: &mut Vec<SceneCommand>, id: &str, source: RectI, x: i32, y: i32) {
    c.push(SceneCommand::Sprite {
        id: format!("{id}-{x}-{y}"),
        texture_id: id.into(),
        source: Some(source),
        destination: RectI::new(x, y, source.width, source.height),
        opacity: 1.,
        blend: BlendMode::Alpha,
    });
}
