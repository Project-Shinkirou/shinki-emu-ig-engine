//! E1 native states 3C (automatic entrance) and 3B (selection and return).
use crate::render::{Text, image_asset};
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
    control::{Notebook, State},
    inference::{Hit, PAGE_X, Selection, item_picture},
};

type Frame = Arc<Vec<u8>>;
type Tick = (Option<Frame>, Option<[u8; 4]>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Entrance,
    Choosing,
    Confirming,
    Done,
}

pub(crate) struct Inference {
    root: PathBuf,
    book: Notebook,
    list: Selection,
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    text: Option<Text>,
    encoding: &'static encoding_rs::Encoding,
    caption: Option<shinki_emu_sdk::TextSceneLayout>,
    cue: bool,
    phase: Phase,
    elapsed: u32,
    pointer: (i32, i32),
    hover: Option<Hit>,
    detail: Option<u8>,
    loaded_detail: Option<u8>,
    result: Option<[u8; 4]>,
    background: bool,
    system_menu: bool,
    dirty: bool,
}

fn upload(
    root: &Path,
    commands: &mut Vec<SceneCommand>,
    id: &str,
    name: &str,
    w: u32,
    h: u32,
) -> Result<(), String> {
    let frame = image_asset(root, &format!("system/{name}.bmp"), Some((w, h)))
        .map_err(|e| format!("E1 inference {name}.bmp: {e}"))?;
    commands.push(SceneCommand::UploadTexture {
        resource_id: id.into(),
        frame,
    });
    Ok(())
}

fn sprite(c: &mut Vec<SceneCommand>, id: &str, src: RectI, x: i32, y: i32, opacity: f32) {
    c.push(SceneCommand::Sprite {
        id: format!("{id}-{}", c.len()),
        texture_id: id.into(),
        source: Some(src),
        destination: RectI::new(x, y, src.width, src.height),
        opacity,
        blend: BlendMode::Alpha,
    });
}

impl Inference {
    pub(crate) fn new(root: &Path, state: &State, mode: u8, index: u8) -> Result<Self, String> {
        let phase = match mode {
            0x3c => Phase::Entrance,
            0x3b => Phase::Choosing,
            _ => return Err(format!("invalid E1 inference state {mode:02X}")),
        };
        let book = state.notebook().ok_or("E1 inference requires a notebook")?;
        let list =
            Selection::new(index).ok_or_else(|| format!("invalid E1 inference index {index}"))?;
        if list.people() {
            if book.people().len() > 40
                || book
                    .people()
                    .iter()
                    .any(|&id| id > 40 || !matches!(book.value(0x60, id), Some(0..=2)))
            {
                return Err("E1 inference: person outside name atlas".into());
            }
        } else if book.order().iter().any(|&id| id >= 100) {
            return Err("E1 inference: evidence outside name atlas".into());
        }
        let mut commands = Vec::new();
        let mut load = |name: &str, w, h| upload(root, &mut commands, name, name, w, h);
        load("infer_black", 800, 600)?;
        load("infer_p", 370, 280)?;
        load("note_no", 175, 420)?;
        if list.people() {
            load("infer_00", 800, 600)?;
            load("note_name01", 264, 820)?;
            load("note_name02", 324, 533)?;
            load("note_name03", 264, 820)?;
            load("note_name04", 264, 820)?;
            load("job", 168, 500)?;
            load("relation", 162, 260)?;
        } else {
            // The spelling is shared by the Japanese executable and the loose file.
            load("inrer_01", 800, 600)?;
            load("proof_name01", 1250, 400)?;
            load("proof_name03", 159, 1060)?;
            load("proof_name04", 159, 560)?;
            load("proof_name05", 159, 40)?;
            load("note_p", 400, 120)?;
        }
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: 800,
                height: 600,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: "epsilon-inference".into(),
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            root: root.into(),
            book: book.clone(),
            list,
            cpu,
            commands,
            phase,
            text: None,
            elapsed: 0,
            pointer: (-1, -1),
            hover: None,
            detail: None,
            encoding: encoding_rs::SHIFT_JIS,
            caption: None,
            cue: false,
            loaded_detail: None,
            result: None,
            background: false,
            system_menu: false,
            dirty: true,
        })
    }

    pub(crate) fn set_encoding(&mut self, encoding: &'static encoding_rs::Encoding) {
        self.encoding = encoding;
    }

    pub(crate) fn take_cue(&mut self) -> Option<&'static str> {
        std::mem::take(&mut self.cue).then_some("se/sys_010.ogg")
    }

    pub(crate) fn set_background(&mut self, frame: Frame) -> Result<(), String> {
        let frame = TextureFrame::from_vec(800, 600, Arc::unwrap_or_clone(frame))
            .map_err(|e| e.to_string())?;
        self.commands.push(SceneCommand::UploadTexture {
            resource_id: "stage".into(),
            frame,
        });
        self.background = true;
        self.dirty = true;
        Ok(())
    }

    pub(crate) fn done(&self) -> bool {
        self.phase == Phase::Done
    }

    pub(crate) fn take_system_menu(&mut self) -> bool {
        std::mem::take(&mut self.system_menu)
    }

    pub(crate) fn tick(&mut self, delta_ms: u32, input: &[RuntimeEvent]) -> Result<Tick, String> {
        if self.done() {
            return Ok((None, None));
        }
        if !self.background {
            return Err("E1 inference requires the stage before the notebook opened".into());
        }
        let mut skip = false;
        for event in input {
            match *event {
                RuntimeEvent::PointerMove { x, y } => {
                    self.pointer = (x as i32, y as i32);
                    if self.phase == Phase::Choosing {
                        let hit = self.list.hit(&self.book, self.pointer.0, self.pointer.1);
                        self.dirty |= self.hover != hit;
                        self.hover = hit;
                        if !self.list.complete()
                            && let Some(Hit::Row(i)) = hit
                        {
                            self.detail = Some(self.list.rows(&self.book)[i]);
                        }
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
                } if self.phase == Phase::Choosing => {
                    // 4A7E2F saves 3B as the return state, not a cancelled answer.
                    self.system_menu = true;
                    self.dirty = true;
                    break;
                }
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space,
                    state: KeyState::Pressed,
                    ..
                } => {
                    if self.phase != Phase::Choosing {
                        skip = true;
                        continue;
                    }
                    let Some(hit) = self.hover else { continue };
                    if let Hit::Row(row) = hit {
                        let id = self.list.rows(&self.book)[row];
                        if self.list.selected(id) {
                            self.detail = None;
                        } else if !self.list.complete() {
                            self.detail = Some(id);
                        }
                    }
                    self.dirty = true;
                    if let Some(result) = self.list.activate(&self.book, hit) {
                        self.cue = true;
                        self.result = Some(result);
                        self.phase = Phase::Confirming;
                        self.elapsed = 0;
                        break;
                    }
                }
                _ => {}
            }
        }
        if !self.dirty && self.phase == Phase::Choosing {
            return Ok((None, None));
        }
        self.elapsed = self.elapsed.saturating_add(delta_ms);
        let mut answer = None;
        let (shift, alpha, fade) = match self.phase {
            Phase::Entrance => {
                if skip || self.elapsed >= 1000 {
                    self.phase = Phase::Done;
                    (0, 1., 0.)
                } else {
                    // 4A6495: logarithmic travel, 0..90 integral degrees over one second.
                    let angle = ((self.elapsed * 90 / 1000) as f64).to_radians();
                    let travel = (200. * (1. + 9. * angle.sin()).log10()).round() as i32;
                    (200 - travel, (self.elapsed as f32 / 750.).min(1.), 0.)
                }
            }
            Phase::Confirming => {
                // 4AAD86 goes straight to state 6; no second yes/no prompt.
                if skip || self.elapsed >= 700 {
                    self.phase = Phase::Done;
                    answer = self.result.take();
                    (0, 1., 1.)
                } else {
                    (0, 1., self.elapsed.saturating_sub(400) as f32 / 300.)
                }
            }
            Phase::Choosing => (0, 1., 0.),
            Phase::Done => unreachable!(),
        };
        self.draw(shift, alpha, fade)?;
        let frame = self
            .cpu
            .capture_frame(&self.commands)
            .map_err(|e| e.to_string())?;
        self.commands.clear();
        self.dirty = false;
        Ok((Some(Arc::new(frame.bytes)), answer))
    }

    fn draw(&mut self, shift: i32, alpha: f32, fade: f32) -> Result<(), String> {
        let c = &mut self.commands;
        let full = RectI::new(0, 0, 800, 600);
        sprite(c, "stage", full, 0, 0, 1.);
        if fade == 1. {
            return Ok(());
        }
        sprite(c, "infer_black", full, 0, 0, alpha);
        let people = self.list.people();
        let base = if people { "infer_00" } else { "inrer_01" };
        sprite(
            c,
            base,
            RectI::new(0, 0, (800 - shift) as u32, 600),
            shift,
            0,
            alpha,
        );
        for (row, &id) in self.list.rows(&self.book).iter().enumerate() {
            let i = row as i32;
            let x = shift + 94 + i / 20 * 170;
            let y = 106 + i % 20 * 21;
            let hovered = self.hover == Some(Hit::Row(row));
            let selected = self.list.selected(id);
            let number_column = if people {
                i / 20
            } else {
                self.list.page() as i32
            };
            sprite(
                c,
                "note_no",
                RectI::new(number_column * 35, i % 20 * 20, 35, 20),
                x - 38,
                y,
                1.,
            );
            let n = i32::from(id);
            if people {
                let version = i32::from(self.book.value(0x60, id).unwrap());
                let src = if version == 0 {
                    RectI::new(0, 0, 132, 20)
                } else {
                    RectI::new((version - 1) * 132, n * 20, 132, 20)
                };
                let name = if selected {
                    "note_name04"
                } else {
                    "note_name01"
                };
                sprite(
                    c,
                    name,
                    src,
                    x,
                    y,
                    if hovered { 1. } else { alpha * 100. / 256. },
                );
                if !self.list.enabled(id) {
                    sprite(c, "note_name01", RectI::new(132, 20, 132, 20), x, y, 1.);
                }
            } else {
                let src = RectI::new(n / 20 * 250, n % 20 * 20, 250, 20);
                sprite(
                    c,
                    "proof_name01",
                    src,
                    x,
                    y,
                    if hovered { 1. } else { alpha * 0.5 },
                );
            }
            if selected {
                sprite(c, "infer_p", RectI::new(308, 190, 20, 20), x - 28, y, 1.);
            }
        }
        if let Some(Hit::Page(button)) = self.hover {
            sprite(
                c,
                "note_p",
                RectI::new(150 + button as i32 * 37, 0, 37, 37),
                PAGE_X[button],
                535,
                1.,
            );
        }
        if self.list.complete() {
            let pressing = self.phase == Phase::Confirming;
            let hot = !pressing && self.hover == Some(Hit::Decide);
            sprite(
                c,
                "infer_p",
                RectI::new(208, if hot { 230 } else { 190 }, 100, 40),
                558,
                541,
                1.,
            );
            if pressing && self.elapsed < 300 {
                let angle = (self.elapsed * 180 / 300) as f32;
                let opacity = angle.to_radians().sin() * 196. / 255.;
                sprite(
                    c,
                    "infer_p",
                    RectI::new(208, 230, 100, 40),
                    558,
                    541,
                    opacity,
                );
            }
        }
        if let Some(id) = self.detail {
            self.draw_detail(id)?;
        }
        if fade > 0. {
            sprite(&mut self.commands, "stage", full, 0, 0, fade);
        }
        Ok(())
    }

    fn draw_detail(&mut self, id: u8) -> Result<(), String> {
        let people = self.list.people();
        let value = |tag| self.book.value(tag, id).unwrap();
        let version = value(if people { 0x65 } else { 0x68 });
        if !people && version == 0 {
            return Ok(());
        }
        let c = &mut self.commands;
        let (w, h) = if people { (135, 168) } else { (107, 136) };
        let changed = self.loaded_detail != Some(id);
        if changed {
            let name = if people {
                let photo = if value(0x61) != 0 { id } else { 0 };
                format!("note_photo{photo:02}")
            } else {
                format!("item0{:02}", item_picture(id, version))
            };
            upload(&self.root, c, "photo", &name, w, h)?;
            self.loaded_detail = Some(id);
        }
        sprite(c, "photo", RectI::new(0, 0, w, h), 439, 105, 1.);
        let mut field = |name, tag, max, x, y, width| -> Result<(), String> {
            let row = value(tag);
            if row >= max {
                return Err(format!("E1 inference: {name} row {row} outside atlas"));
            }
            sprite(
                c,
                name,
                RectI::new(0, 20 * i32::from(row), width, 20),
                x,
                y,
                1.,
            );
            Ok(())
        };
        if people {
            field("job", 0x63, 25, 615, 169, 162)?;
            field("relation", 0x64, 13, 615, 211, 162)?;
            let v = i32::from(value(0x60));
            let row = i32::from(id);
            if v != 0 {
                sprite(
                    c,
                    "note_name02",
                    RectI::new((v - 1) * 162, row * 13, 162, 13),
                    615,
                    113,
                    1.,
                );
                sprite(
                    c,
                    "note_name03",
                    RectI::new((v - 1) * 132, row * 20, 132, 20),
                    630,
                    127,
                    1.,
                );
            } else {
                sprite(c, "note_name03", RectI::new(0, 0, 132, 20), 630, 113, 1.);
            }
        } else {
            field("proof_name03", 0x76, 53, 618, 127, 159)?;
            field("proof_name04", 0x77, 28, 618, 169, 159)?;
            field("proof_name05", 0x78, 2, 618, 211, 159)?;
        }
        if version != 0 {
            let chinese =
                self.encoding == encoding_rs::GBK || self.encoding == encoding_rs::GB18030;
            let text = match &mut self.text {
                Some(text) => text,
                None => self.text.insert(Text::new(chinese)?),
            };
            if changed {
                let (prefix, y) = if people { ('c', 297) } else { ('i', 255) };
                let bytes =
                    crate::e1_text(&self.root, &format!("{prefix}{id:02}_{version:02}.tx"))?;
                let mut region = text.region(
                    &bytes,
                    self.encoding,
                    RectI::new(436, y, 342, 525 - y as u32),
                )?;
                region.request.constraint.font_size = 18.;
                region.request.constraint.line_height = 21.;
                region.rgba = [47, 47, 47, 255];
                self.caption = Some(region);
            }
            let parts = text
                .scene
                .frame_parts(self.caption.as_slice(), 1.)
                .map_err(|e| e.to_string())?;
            c.extend(parts.lifecycle);
            for layer in parts.layouts {
                c.extend(layer.commands);
            }
        }
        Ok(())
    }
}
