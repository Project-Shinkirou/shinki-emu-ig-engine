//! E1 travel (49B4A0) and search (49D950). Masks use the native blue byte.
use crate::render::image_asset;
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand, TextureFrame,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use system_epsilon::{
    control::State,
    map::{Hit, Map as Model, Selection},
};

type Frame = Arc<Vec<u8>>;

pub(crate) struct Map {
    root: PathBuf,
    model: Model,
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    mask: Option<TextureFrame>,
    pointer: Option<(i32, i32)>,
    elapsed: u32,
    opening: bool,
    departing: Option<usize>,
    dirty: bool,
}

fn bitmap(root: &Path, name: &str, width: u32, height: u32) -> Result<TextureFrame, String> {
    image_asset(root, name, Some((width, height))).map_err(|e| format!("E1 map {name}: {e}"))
}

fn upload(commands: &mut Vec<SceneCommand>, id: &str, frame: TextureFrame) {
    commands.push(SceneCommand::UploadTexture {
        resource_id: id.into(),
        frame,
    });
}

fn sprite(
    commands: &mut Vec<SceneCommand>,
    name: &str,
    source: RectI,
    destination: RectI,
    opacity: f32,
) {
    commands.push(SceneCommand::Sprite {
        id: format!("map-{name}-{}", commands.len()),
        texture_id: name.into(),
        source: Some(source),
        destination,
        opacity,
        blend: BlendMode::Alpha,
    });
}

impl Map {
    pub(crate) fn new(root: &Path, state: &State, tag: u8, a: u8, b: u8) -> Result<Self, String> {
        let model = Model::new(root, state, tag, a, b)?;
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: 800,
                height: 600,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: "epsilon-map".into(),
            })
            .map_err(|e| e.to_string())?;
        let mut map = Self {
            root: root.into(),
            model,
            cpu,
            commands: Vec::with_capacity(24),
            mask: None,
            pointer: None,
            elapsed: 0,
            opening: true,
            departing: None,
            dirty: true,
        };
        if map.model.travel {
            let photos = if a == 17 {
                "map_move_p03"
            } else {
                "map_move_p02"
            };
            for (id, file, w, h) in [
                ("base", "map_move", 800, 600),
                ("text", "map_move_p", 256, 504),
                ("labels", "map_move_p01", 360, 280),
                ("photos", photos, 602, 755),
            ] {
                upload(
                    &mut map.commands,
                    id,
                    bitmap(root, &format!("system/{file}.bmp"), w, h)?,
                );
            }
        } else {
            map.load_room()?;
            upload(
                &mut map.commands,
                "cursor",
                bitmap(root, "system/search_p.bmp", 220, 51)?,
            );
        }
        upload(
            &mut map.commands,
            "window",
            bitmap(root, "system/map_win.bmp", 80, 141)?,
        );
        Ok(map)
    }

    fn load_room(&mut self) -> Result<(), String> {
        let name = self.model.room();
        let base = bitmap(&self.root, &format!("bmp/{name}.bmp"), 800, 600)?;
        self.mask = Some(bitmap(&self.root, &format!("bmp/{name}_m.bmp"), 800, 600)?);
        upload(&mut self.commands, "base", base);
        self.opening = true;
        self.elapsed = 0;
        self.dirty = true;
        Ok(())
    }

    fn hit(&self) -> Hit {
        let Some((x, y)) = self.pointer else {
            return Hit::None;
        };
        let blue = self.mask.as_ref().map_or(0, |mask| {
            mask.rgba8.as_slice()[((y * 800 + x) * 4 + 2) as usize]
        });
        self.model.hit(x, y, blue)
    }

    pub(crate) fn tick(
        &mut self,
        delta_ms: u32,
        input: &[RuntimeEvent],
    ) -> Result<(Option<Frame>, Option<Selection>), String> {
        let duration = if self.model.travel { 500 } else { 300 };
        let skip = input.iter().any(|event| {
            matches!(
                event,
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed
                } | RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                }
            )
        });
        if self.opening || self.departing.is_some() {
            self.elapsed = self.elapsed.saturating_add(delta_ms);
            self.dirty = true;
        }
        if let Some(index) = self.departing {
            // State 3 expands the highlighted label; state 4 fades to black.
            if skip {
                self.elapsed = if self.elapsed.saturating_sub(delta_ms) < 500 {
                    500
                } else {
                    1000
                };
            }
            if self.elapsed >= 1000 {
                return Ok((Some(self.draw()?), self.model.selection(index)));
            }
            return Ok((Some(self.draw()?), None));
        }
        let opening = self.opening;
        if opening && (skip || self.elapsed >= duration) {
            self.opening = false;
            self.elapsed = 0;
        }
        for event in input {
            let action = match *event {
                RuntimeEvent::PointerMove { x, y } => {
                    let point = ((0.0..800.0).contains(&x) && (0.0..600.0).contains(&y))
                        .then_some((x as i32, y as i32));
                    if point != self.pointer {
                        let old = self.hit();
                        self.pointer = point;
                        self.dirty |= !self.model.travel || old != self.hit();
                    }
                    continue;
                }
                _ if opening => continue,
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                } => self.hit(),
                RuntimeEvent::PointerButton {
                    button: PointerButton::Secondary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Escape,
                    state: KeyState::Pressed,
                    ..
                } if self.model.zoom => Hit::ExitZoom,
                _ => continue,
            };
            match action {
                Hit::None => continue,
                Hit::Zoom | Hit::ExitZoom => {
                    self.model.zoom = action == Hit::Zoom;
                    self.load_room()?;
                }
                Hit::Select(index) if self.model.travel => {
                    self.departing = Some(index);
                    self.elapsed = 0;
                    self.dirty = true;
                }
                Hit::Select(index) => return Ok((None, self.model.selection(index))),
            }
            break;
        }
        Ok((if self.dirty { Some(self.draw()?) } else { None }, None))
    }

    fn draw(&mut self) -> Result<Frame, String> {
        let hit = self.departing.map_or_else(|| self.hit(), Hit::Select);
        let commands = &mut self.commands;
        commands.push(SceneCommand::clear([0, 0, 0, 255]));
        let screen = RectI::new(0, 0, 800, 600);
        sprite(commands, "base", screen, screen, 1.0);
        sprite(
            commands,
            "window",
            RectI::new(0, 0, 15, 141),
            RectI::new(785, 459, 15, 141),
            1.0,
        );
        if self.model.travel {
            for (i, id, x, y, width, used) in self.model.labels() {
                let selected = hit == Hit::Select(i);
                let column = if selected { 2 } else { i32::from(used) };
                let label = RectI::new(width * column, id * 28, width as u32, 28);
                let dest = RectI::new(x, y, width as u32, 28);
                if selected && self.departing.is_some() && self.elapsed < 500 {
                    let w = self.elapsed / 10;
                    let h = self.elapsed * 26 / 500;
                    let pulse = (self.elapsed as f32 * std::f32::consts::PI / 500.0).sin();
                    sprite(
                        commands,
                        "labels",
                        label,
                        RectI::new(
                            x - (w / 2) as i32,
                            y - (h / 2) as i32,
                            width as u32 + w,
                            28 + h,
                        ),
                        pulse * 180.0 / 255.0,
                    );
                }
                sprite(commands, "labels", label, dest, 1.0);
                if selected {
                    for (src, y, height) in
                        [(480, 518, 22), (48 * id, 518, 24), (48 * id + 24, 541, 24)]
                    {
                        sprite(
                            commands,
                            "text",
                            RectI::new(0, src, 256, height),
                            RectI::new(343, y, 256, height),
                            1.0,
                        );
                    }
                    sprite(
                        commands,
                        "photos",
                        RectI::new(id % 2 * 300, id / 2 * 151, 300, 151),
                        RectI::new(41, 442, 300, 151),
                        1.0,
                    );
                }
            }
        } else if let Some((x, y)) = self.pointer {
            let (column, offset) = match hit {
                Hit::Zoom => (3, 18),
                Hit::ExitZoom => (2, 51),
                Hit::Select(_) => (1, 51),
                Hit::None => (0, 51),
            };
            sprite(
                commands,
                "cursor",
                RectI::new(column * 55, 0, 55, 51),
                RectI::new(x, y - offset, 55, 51),
                1.0,
            );
        }
        let mut frame = self
            .cpu
            .capture_frame(commands)
            .map_err(|e| e.to_string())?;
        commands.clear();
        self.dirty = false;
        let fade = if self.opening {
            self.elapsed * 255 / if self.model.travel { 500 } else { 300 }
        } else if self.departing.is_some() {
            (1000u32.saturating_sub(self.elapsed) * 255 / 500).min(255)
        } else {
            255
        };
        if fade < 255 {
            for pixel in frame.bytes.as_chunks_mut::<4>().0 {
                for channel in &mut pixel[..3] {
                    *channel = (u32::from(*channel) * fade / 255) as u8;
                }
            }
        }
        Ok(Arc::new(frame.bytes))
    }
}
