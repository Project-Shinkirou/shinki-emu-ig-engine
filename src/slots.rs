//! E2 native save/load surfaces. Only the session applies a confirmed request.
use crate::{Archive, persistence::local_time, render::surface};
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand, TextureFrame,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};
use system_epsilon::{
    Revision,
    save::{Config, Slot, SlotTime, inspect_saves},
    slots::{PAGE_SIZE, Selection, Target, current_thumbnail, origin, thumbnail},
};

type Frame = Arc<Vec<u8>>;

#[derive(Clone, Copy, Default)]
enum Card {
    #[default]
    Empty,
    Invalid,
    Saved(SlotTime, u8),
}

impl Card {
    fn enabled(self, saving: bool) -> bool {
        match self {
            Card::Empty => saving,
            Card::Invalid => false,
            Card::Saved(..) => true,
        }
    }
}

pub(crate) struct Menu {
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    directory: PathBuf,
    saving: bool,
    clip: bool,
    opening_ms: u32,
    closing_ms: Option<u32>,
    selection: Selection,
    cards: [Card; PAGE_SIZE],
    previous: Option<Selection>,
    save_time: Option<SlotTime>,
    memos: [Vec<u8>; PAGE_SIZE],
    editing: Option<Vec<u8>>,
    edited: Option<Vec<u8>>,
    over_memo: bool,
    memo_text: Option<crate::render::Text>,
    encoding: &'static encoding_rs::Encoding,
}

impl Menu {
    pub(crate) fn new(
        root: &Path,
        config: &Config,
        directory: &Path,
        saving: bool,
        backdrop: Option<Frame>,
        encoding: &'static encoding_rs::Encoding,
    ) -> Result<Self, String> {
        if config.revision() != Revision::E2 {
            return Err("E2 slot menu requires E2 config".into());
        }
        let mut archive = Archive::open_images(root, "system.dat").map_err(|e| e.to_string())?;
        let mut commands = Vec::with_capacity(256);
        for (id, name, w, h) in [
            (
                "base",
                if saving {
                    "save_base.bmp"
                } else {
                    "load_base.bmp"
                },
                800,
                600,
            ),
            (
                "dialog",
                if saving {
                    "save_p02.bmp"
                } else {
                    "load_p02.bmp"
                },
                798,
                184,
            ),
            ("parts", "save_p.bmp", 536, 416),
            ("day", "sl_day.bmp", 312, 120),
            ("date", "data0-9.bmp", 96, 11),
            ("number", "no0-9.bmp", 88, 17),
            ("page", "page0-9.bmp", 88, 11),
        ] {
            if id == "base"
                && let Some(pixels) = &backdrop
            {
                commands.push(SceneCommand::UploadTexture {
                    resource_id: id.into(),
                    frame: TextureFrame::from_vec(800, 600, pixels.as_ref().clone())
                        .map_err(|e| e.to_string())?,
                });
                continue;
            }
            let frame = archive
                .entry(name.as_bytes())
                .and_then(|file| surface(file, w, h, false))
                .map_err(|e| format!("E2 slots system.dat/{name}: {e}"))?;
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
                profile: "epsilon-slots".into(),
            })
            .map_err(|e| e.to_string())?;
        let mut menu = Self {
            cpu,
            commands,
            directory: directory.into(),
            saving,
            clip: backdrop.is_some(),
            opening_ms: if backdrop.is_some() { 0 } else { 600 },
            closing_ms: None,
            selection: if backdrop.is_some() {
                Selection::clip()
            } else {
                Selection::restore_page(config, saving).map_err(|_| "invalid E2 slot page")?
            },
            cards: [Card::Empty; PAGE_SIZE],
            previous: None,
            save_time: (backdrop.is_some() && saving).then(local_time),
            memos: Default::default(),
            editing: None,
            edited: None,
            over_memo: false,
            memo_text: None,
            encoding,
        };
        menu.read_page()?;
        Ok(menu)
    }

    pub(crate) fn set_preview(&mut self, rgba: &[u8]) -> Result<(), String> {
        let pixels = current_thumbnail(rgba).ok_or("E2 save preview requires 800x600 RGBA")?;
        self.upload("current".into(), pixels)
    }

    fn upload(&mut self, resource_id: String, pixels: Vec<u8>) -> Result<(), String> {
        let frame = TextureFrame::from_vec(100, 75, pixels).map_err(|e| e.to_string())?;
        self.commands
            .push(SceneCommand::UploadTexture { resource_id, frame });
        Ok(())
    }

    fn read_page(&mut self) -> Result<(), String> {
        let inventory = match inspect_saves(&self.directory) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Default::default(),
            Err(e) => return Err(format!("E2 slot directory: {e}")),
        };
        self.cards.fill(Card::Empty);
        for i in 0..if self.clip { 1 } else { PAGE_SIZE } {
            self.memos[i].clear();
            let id = self.selection.id(i);
            if !inventory.slot_bytes.contains_key(&id) {
                continue;
            }
            match Slot::load(&self.directory, Revision::E2, id) {
                Ok(slot) => {
                    self.memos[i].extend_from_slice(slot.e2_memo().ok_or("not an E2 memo")?);
                    self.upload(
                        format!("preview{i}"),
                        thumbnail(&slot).ok_or("not an E2 slot")?,
                    )?;
                    // 436E08 indexes the scene-day atlas with the one-based byte.
                    self.cards[i] = Card::Saved(slot.timestamp(), slot.as_bytes()[0x1d5747]);
                }
                Err(e) if e.kind() == io::ErrorKind::InvalidData => self.cards[i] = Card::Invalid,
                Err(e) => return Err(format!("E2 slot {id:02}: {e}")),
            }
        }
        Ok(())
    }

    pub(crate) fn take_slot(&mut self) -> Option<u32> {
        self.selection.take_slot()
    }

    pub(crate) fn take_memo(&mut self) -> Option<Vec<u8>> {
        self.edited.take()
    }

    pub(crate) fn tick(
        &mut self,
        elapsed_ms: u32,
        input: &[RuntimeEvent],
        config: &mut Config,
    ) -> Result<(Option<Frame>, bool), String> {
        if self.clip && !self.cards[0].enabled(self.saving) {
            return Ok((None, true));
        }
        let input = if let Some(ms) = &mut self.closing_ms {
            *ms = ms.saturating_add(elapsed_ms);
            if *ms >= 400 {
                self.selection.activate(|_| true);
                return Ok((None, true));
            }
            self.previous = None;
            &[][..]
        } else {
            input
        };
        let opening = self.opening_ms < 600;
        if opening {
            self.opening_ms = self.opening_ms.saturating_add(elapsed_ms).min(600);
            self.previous = None;
        }
        for event in input {
            if opening {
                match event {
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Secondary,
                        state: KeyState::Pressed,
                    }
                    | RuntimeEvent::Key {
                        code: KeyCode::Escape,
                        state: KeyState::Pressed,
                        ..
                    } => return Ok((None, true)),
                    RuntimeEvent::PointerButton {
                        button: PointerButton::Primary,
                        state: KeyState::Pressed,
                    }
                    | RuntimeEvent::Key {
                        code: KeyCode::Enter | KeyCode::NumpadEnter,
                        state: KeyState::Pressed,
                        ..
                    } => self.opening_ms = 600,
                    _ => {}
                }
                continue;
            }
            if let Some(draft) = self.editing.as_mut() {
                self.previous = None;
                match event {
                    RuntimeEvent::TextInput { text } => append_memo(draft, text, self.encoding),
                    RuntimeEvent::Key {
                        code: KeyCode::Backspace,
                        state: KeyState::Pressed | KeyState::Repeated,
                        ..
                    } => {
                        if let Some(text) = self
                            .encoding
                            .decode_without_bom_handling_and_without_replacement(draft)
                        {
                            let n = text.chars().next_back().map_or(0, |c| {
                                self.encoding.encode(c.encode_utf8(&mut [0; 4])).0.len()
                            });
                            draft.truncate(draft.len().saturating_sub(n));
                        }
                    }
                    RuntimeEvent::Key {
                        code: KeyCode::Enter | KeyCode::NumpadEnter,
                        state: KeyState::Pressed,
                        ..
                    } => {
                        if draft.len() < 50 {
                            self.edited = self.editing.take();
                        }
                        break;
                    }
                    RuntimeEvent::Key {
                        code: KeyCode::Escape,
                        state: KeyState::Pressed,
                        ..
                    }
                    | RuntimeEvent::PointerButton {
                        button: PointerButton::Secondary,
                        state: KeyState::Pressed,
                    } => {
                        self.editing = None;
                        break;
                    }
                    _ => {}
                }
                continue;
            }
            match *event {
                RuntimeEvent::PointerMove { x, y } => {
                    self.over_memo = self.saving
                        && self.selection.dialog().is_some()
                        && (225.0..577.0).contains(&x)
                        && (324.0..344.0).contains(&y);
                    self.selection.point(x, y);
                }
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                } if self.over_memo && self.selection.dialog().is_some() => {
                    let i = self.selection.dialog().unwrap();
                    self.editing = Some(self.edited.as_ref().unwrap_or(&self.memos[i]).clone());
                    self.previous = None;
                    break;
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
                    self.edited = None;
                    self.over_memo = false;
                    if self.clip || self.selection.cancel() {
                        return Ok((None, true));
                    }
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
                    let page = self.selection.page();
                    let dialog = self.selection.dialog();
                    let cancel = self.selection.hover() == Some(Target::Cancel);
                    if self.clip && (cancel || self.selection.hover() == Some(Target::Ok)) {
                        self.closing_ms = Some(0);
                        self.previous = None;
                        break;
                    }
                    if self
                        .selection
                        .activate(|i| self.cards[i].enabled(self.saving))
                    {
                        return Ok((None, true));
                    }
                    if cancel {
                        self.edited = None;
                        self.over_memo = false;
                    }
                    if self.selection.page() != page {
                        self.read_page()?;
                        self.selection
                            .remember_page(config, self.saving)
                            .map_err(|_| "invalid E2 slot config")?;
                    }
                    if self.selection.dialog() != dialog {
                        if dialog.is_none() && self.saving {
                            self.save_time = Some(local_time());
                        }
                        // Never route a second click in this batch through a modal boundary.
                        break;
                    }
                }
                RuntimeEvent::Key {
                    code,
                    state: KeyState::Pressed | KeyState::Repeated,
                    ..
                } => match code {
                    KeyCode::ArrowUp | KeyCode::Numpad8 => self.selection.navigate(false, true),
                    KeyCode::ArrowDown | KeyCode::Numpad2 => self.selection.navigate(false, false),
                    KeyCode::ArrowLeft | KeyCode::Numpad4 => self.selection.navigate(true, true),
                    KeyCode::ArrowRight | KeyCode::Numpad6 => self.selection.navigate(true, false),
                    _ => {}
                },
                RuntimeEvent::Wheel { delta_y, .. } if !self.saving && delta_y != 0.0 => {
                    self.selection.navigate(false, delta_y < 0.0);
                }
                _ => {}
            }
        }
        if self.previous == Some(self.selection) && self.commands.is_empty() {
            return Ok((None, false));
        }
        let (shade, alpha, offset) = self
            .closing_ms
            .map_or_else(|| clip_opening(self.opening_ms), clip_closing);
        self.draw(shade);
        if self.editing.is_some() {
            self.commands.push(SceneCommand::rect(
                "memo-edit",
                225,
                324,
                352,
                20,
                [255, 255, 255, 255],
            ));
        }
        let memo = self.editing.as_ref().or(self.edited.as_ref());
        if let Some(i) = self.selection.dialog()
            && alpha != 0
            && !crate::render::blank_line(memo.unwrap_or(&self.memos[i]), self.encoding)
        {
            if self.memo_text.is_none() {
                self.memo_text = Some(crate::render::Text::new(self.encoding == encoding_rs::GBK)?);
            }
            let text = self.memo_text.as_mut().unwrap();
            let mut layout = text.region(
                memo.unwrap_or(&self.memos[i]),
                self.encoding,
                RectI::new(226, 328, 350, 20),
            )?;
            layout.request.constraint.font_size = 16.;
            layout.request.constraint.line_height = 18.;
            layout.request.constraint.max_lines = Some(1);
            layout.rgba = [0, 0, 0, 255];
            let frame = text
                .scene
                .frame_parts(&[layout], 1.)
                .map_err(|e| e.to_string())?;
            self.commands.extend(frame.lifecycle);
            for layer in frame.layouts {
                self.commands.extend(layer.commands);
            }
        } else if let Some(text) = &mut self.memo_text {
            self.commands.extend(text.scene.clear());
        }
        if self.opening_ms < 600 || self.closing_ms.is_some() {
            let mut panel = false;
            for cmd in &mut self.commands {
                if let SceneCommand::Sprite {
                    texture_id,
                    destination,
                    opacity,
                    ..
                } = cmd
                {
                    panel |= texture_id == "dialog";
                    if panel {
                        destination.y += offset;
                        *opacity *= f32::from(alpha) / 255.;
                    }
                }
            }
        }
        let frame = self
            .cpu
            .capture_frame(&self.commands)
            .map_err(|e| e.to_string())?;
        self.commands.clear();
        self.previous = Some(self.selection);
        Ok((Some(Arc::new(frame.bytes)), false))
    }

    fn draw(&mut self, shade: u8) {
        let c = &mut self.commands;
        let hover = self.selection.hover();
        c.push(SceneCommand::clear([0, 0, 0, 255]));
        sprite(c, "base", 0, 0, 800, 600, 0, 0);
        if !self.clip {
            let page = self.selection.page() as i32;
            sprite(c, "page", (page + 1) * 8, 0, 8, 11, 755, 39);
            sprite(c, "page", 48, 0, 8, 11, 771, 39);
            match hover {
                Some(Target::Page(p)) => {
                    let p = p as i32;
                    let x = if p < 3 { 572 + p * 24 } else { 574 + p * 23 };
                    sprite(c, "parts", p * 28, 332, 28, 28, x, 30);
                }
                Some(Target::Exit) => sprite(c, "parts", 168, 332, 56, 26, 726, 56),
                _ => {}
            }
            for (i, card) in self.cards.iter().enumerate() {
                let (x, y) = origin(i);
                let id = self.selection.id(i) as i32;
                let selected = hover == Some(Target::Card(i)) || self.selection.dialog() == Some(i);
                sprite(c, "parts", 0, if id == 0 { 0 } else { 93 }, 376, 93, x, y);
                sprite(
                    c,
                    "parts",
                    428,
                    if selected { 164 } else { 82 },
                    108,
                    82,
                    x + 25,
                    y + 7,
                );
                sprite(c, "parts", 428, 0, 108, 82, x + 25, y + 7);
                for (digit, offset) in [(10, 46), ((id + 1) / 10, 38), ((id + 1) % 10, 32)] {
                    sprite(
                        c,
                        "number",
                        digit * 8,
                        if digit == 10 { 0 } else { 10 },
                        8,
                        if digit == 10 { 17 } else { 7 },
                        x + 5,
                        y + offset,
                    );
                }
                if let Card::Saved(time, day) = *card {
                    sprite(c, &format!("preview{i}"), 2, 1, 96, 72, x + 31, y + 12);
                    date(c, time, x + 186, y + 14);
                    scene(c, day, x + 194, y + 35);
                }
            }
        }
        let Some(i) = self.selection.dialog() else {
            return;
        };
        c.push(SceneCommand::rect(
            "shade",
            0,
            0,
            800,
            600,
            [0, 0, 0, shade],
        ));
        sprite(
            c,
            "dialog",
            if self.selection.id(i) == 0 { 0 } else { 399 },
            0,
            399,
            184,
            201,
            216,
        );
        let texture = if self.saving {
            "current".into()
        } else {
            format!("preview{i}")
        };
        c.push(SceneCommand::Sprite {
            id: "confirmation".into(),
            texture_id: texture,
            source: Some(RectI::new(0, 0, 100, 75)),
            destination: RectI::new(230, 262, 50, 38),
            opacity: 1.0,
            blend: BlendMode::Alpha,
        });
        if self.saving {
            if let Some(time) = self.save_time {
                date(c, time, 336, 264);
            }
        } else if let Card::Saved(time, day) = self.cards[i] {
            date(c, time, 336, 264);
            scene(c, day, 336, 286);
        }
        if let Some(button @ (Target::Ok | Target::Cancel)) = hover {
            let index = i32::from(button == Target::Cancel);
            let mode = i32::from(self.saving);
            sprite(
                c,
                "parts",
                214 * mode + index * 107,
                236,
                107,
                46,
                294 + mode + index * 107,
                346,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sprite(c: &mut Vec<SceneCommand>, name: &str, sx: i32, sy: i32, w: u32, h: u32, x: i32, y: i32) {
    c.push(SceneCommand::Sprite {
        id: format!("{name}-{x}-{y}-{sy}"),
        texture_id: name.into(),
        source: Some(RectI::new(sx, sy, w, h)),
        destination: RectI::new(x, y, w, h),
        opacity: 1.0,
        blend: BlendMode::Alpha,
    });
}

fn date(c: &mut Vec<SceneCommand>, t: SlotTime, x: i32, y: i32) {
    for (value, offset, count) in [
        (t.year, 0, 4),
        (t.month, 40, 2),
        (t.day, 64, 2),
        (t.hour, 88, 2),
        (t.minute, 112, 2),
    ] {
        let mut number = i32::from(value);
        for index in (0..count).rev() {
            sprite(
                c,
                "date",
                (number % 10) * 8,
                0,
                8,
                11,
                x + offset + index * 8,
                y,
            );
            number /= 10;
        }
    }
    sprite(c, "date", 80, 0, 8, 11, x + 32, y);
    sprite(c, "date", 80, 0, 8, 11, x + 56, y);
    sprite(c, "date", 80, 0, 7, 11, x + 81, y);
    sprite(c, "date", 88, 0, 5, 11, x + 107, y);
}

fn scene(c: &mut Vec<SceneCommand>, day: u8, x: i32, y: i32) {
    if (1..=40).contains(&day) {
        let i = i32::from(day - 1);
        sprite(c, "day", i / 10 * 78, i % 10 * 12, 78, 12, x, y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_records_are_not_empty_save_targets() {
        assert!(Card::Empty.enabled(true));
        assert!(!Card::Empty.enabled(false));
        assert!(!Card::Invalid.enabled(true));
        assert!(!Card::Invalid.enabled(false));
    }
}

fn append_memo(draft: &mut Vec<u8>, text: &str, encoding: &'static encoding_rs::Encoding) {
    for ch in text.chars().filter(|c| !c.is_control()) {
        let mut buf = [0; 4];
        let (bytes, _, invalid) = encoding.encode(ch.encode_utf8(&mut buf));
        if invalid {
            continue;
        }
        if draft.len() + bytes.len() >= 50 {
            break;
        }
        draft.extend_from_slice(&bytes);
    }
}

#[test]
fn memo_input_does_not_split_double_byte_characters() {
    for encoding in [encoding_rs::SHIFT_JIS, encoding_rs::GBK] {
        let mut draft = vec![b'a'; 47];
        append_memo(&mut draft, "日\n", encoding);
        assert_eq!(draft.len(), 49);
        assert!(
            encoding
                .decode_without_bom_handling_and_without_replacement(&draft)
                .is_some()
        );
        draft.truncate(48);
        draft[47] = b'b';
        append_memo(&mut draft, "日", encoding);
        assert_eq!(draft.len(), 48);
    }
}

fn clip_opening(ms: u32) -> (u8, u8, i32) {
    let slide = ms.saturating_sub(300).min(300);
    (
        (160 * ms.min(300) / 300) as u8,
        (255 * slide / 300) as u8,
        (28 * slide / 300) as i32 - 28,
    )
}

#[test]
fn clip_dim_precedes_slide() {
    assert_eq!(clip_opening(0), (0, 0, -28));
    assert_eq!(clip_opening(150), (80, 0, -28));
    assert_eq!(clip_opening(300), (160, 0, -28));
    assert_eq!(clip_opening(450), (160, 127, -14));
    assert_eq!(clip_opening(600), (160, 255, 0));
    assert_eq!(clip_opening(u32::MAX), (160, 255, 0));
}

fn clip_closing(ms: u32) -> (u8, u8, i32) {
    let elapsed = ms.min(400);
    let degrees = 90 * elapsed / 400;
    let offset = (f64::from(degrees).to_radians().sin() * 28.) as i32;
    (160, (254 - 254 * elapsed / 400) as u8, offset)
}

#[test]
fn clip_exit_moves_down_before_releasing_selection() {
    assert_eq!(clip_closing(0), (160, 254, 0));
    assert_eq!(clip_closing(200), (160, 127, 19));
    assert_eq!(clip_closing(400), (160, 0, 28));
}
