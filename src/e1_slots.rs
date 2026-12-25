//! E1 load (432D10) and save (45C470). The session owns slot commits.
use crate::{persistence::local_time, render::image_asset};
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
    slots::{PAGE_SIZE, PAGES, Target, origin},
};

type Frame = Arc<Vec<u8>>;

// 461AF1..461B2E: take the top-left pixel of each 8x8 block, including
// the reserved byte. Unlike E2, the saved image is already thumbnail-sized.
pub(crate) fn native_thumbnail(rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut pixels = sample(rgba)?;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(pixels)
}

fn sample(rgba: &[u8]) -> Result<Vec<u8>, String> {
    if rgba.len() != 800 * 600 * 4 {
        return Err("E1 save preview requires 800x600 RGBA".into());
    }
    let mut pixels = Vec::with_capacity(100 * 75 * 4);
    for row in rgba.as_chunks::<{ 800 * 4 }>().0.iter().step_by(8) {
        for block in row.as_chunks::<{ 8 * 4 }>().0 {
            pixels.extend_from_slice(&block[..4]);
        }
    }
    Ok(pixels)
}

// 4379EF copies the slot DIB; 437A29 copies only the three color bytes.
fn preview(bgra: &[u8]) -> Vec<u8> {
    let mut pixels = bgra.to_vec();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    pixels
}

#[derive(Clone, Copy, Default)]
enum Card {
    #[default]
    Empty,
    Invalid,
    Saved {
        time: SlotTime,
        curtain: u8,
        day: u8,
    },
}

impl Card {
    fn enabled(self, saving: bool) -> bool {
        match self {
            Self::Empty => saving,
            Self::Invalid => false,
            Self::Saved { .. } => true,
        }
    }
}

// The clickable numbers and the centers of the 34x34 highlights differ.
const PAGE_X: [i32; PAGES] = [638, 662, 685, 708, 732, 754];
const PAGE_HIT: [(i32, i32); PAGES] = [
    (645, 665),
    (669, 689),
    (693, 712),
    (716, 736),
    (740, 759),
    (762, 782),
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Selection {
    page: usize,
    hover: Option<Target>,
    dialog: Option<usize>,
    confirmed: Option<u32>,
}

impl Selection {
    fn id(self, i: usize) -> u32 {
        (self.page * PAGE_SIZE + i) as u32
    }

    // 4329E7..432C2A and 45C147..45C38F: Win32 PtInRect, exclusive ends.
    fn point(&mut self, x: f32, y: f32, cards: &[Card; PAGE_SIZE], saving: bool) {
        let hit = |l: i32, t: i32, r: i32, b: i32| {
            (l as f32..r as f32).contains(&x) && (t as f32..b as f32).contains(&y)
        };
        self.hover = if self.dialog.is_some() {
            if hit(304, 326, 395, 358) {
                Some(Target::Ok)
            } else if hit(434, 326, 525, 358) {
                Some(Target::Cancel)
            } else {
                None
            }
        } else if hit(732, 62, 779, 77) {
            Some(Target::Exit)
        } else if let Some(page) = PAGE_HIT.iter().position(|&(l, r)| hit(l, 25, r, 45)) {
            (page != self.page).then_some(Target::Page(page))
        } else {
            (0..PAGE_SIZE)
                .find(|&i| {
                    let (l, t) = origin(i);
                    hit(l, t, l + 376, t + 93) && cards[i].enabled(saving)
                })
                .map(Target::Card)
        };
    }

    fn navigate(&mut self, horizontal: bool, back: bool) {
        self.hover = Some(if self.dialog.is_some() {
            if back { Target::Ok } else { Target::Cancel }
        } else {
            Target::Card(match self.hover {
                Some(Target::Card(i)) if horizontal => (i + 5) % PAGE_SIZE,
                Some(Target::Card(i)) => (i + if back { PAGE_SIZE - 1 } else { 1 }) % PAGE_SIZE,
                _ if back => 0,
                _ if horizontal => 9,
                _ => 4,
            })
        });
    }

    fn cancel(&mut self) -> bool {
        self.hover = self.dialog.take().map(Target::Card);
        self.hover.is_none()
    }

    fn activate(&mut self, cards: &[Card; PAGE_SIZE], saving: bool) -> bool {
        match self.hover {
            Some(Target::Card(i)) if cards[i].enabled(saving) => {
                self.dialog = Some(i);
                self.hover = None;
            }
            Some(Target::Page(page)) => {
                self.page = page;
                self.hover = None;
            }
            Some(Target::Exit | Target::Cancel) => return self.cancel(),
            Some(Target::Ok) => {
                self.confirmed = self.dialog.map(|i| self.id(i));
                return self.confirmed.is_some();
            }
            _ => {}
        }
        false
    }
}

pub(crate) struct Menu {
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    directory: PathBuf,
    saving: bool,
    save_time: Option<SlotTime>,
    cards: [Card; PAGE_SIZE],
    selection: Selection,
    previous: Option<Selection>,
}

impl Menu {
    pub(crate) fn new(
        root: &Path,
        config: &Config,
        directory: &Path,
        saving: Option<&[u8]>,
    ) -> Result<Self, String> {
        if config.revision() != Revision::E1 {
            return Err("E1 slot browser requires E1 config".into());
        }
        // 4329A4/45C104 read 5B9CA61 relative to Config.dat at 5B9CA30.
        let page = usize::from(config.as_bytes()[0x31]);
        if page >= PAGES {
            return Err(format!("invalid E1 save page {page}"));
        }
        let mode = if saving.is_some() { "save" } else { "load" };
        let mut commands = Vec::with_capacity(224);
        for (id, name, size) in [
            ("base", format!("system/{mode}_base.bmp"), (800, 600)),
            ("parts", format!("system/{mode}_parts.bmp"), (376, 498)),
            ("number", "system/number.bmp".into(), (132, 15)),
            ("curtain", "system/curtain.bmp".into(), (82, 405)),
            ("day", "system/s_day.bmp".into(), (82, 780)),
        ] {
            let frame =
                image_asset(root, &name, Some(size)).map_err(|e| format!("E1 {name}: {e}"))?;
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
                profile: "epsilon-e1-slots".into(),
            })
            .map_err(|e| e.to_string())?;
        let mut menu = Self {
            cpu,
            commands,
            directory: directory.into(),
            saving: saving.is_some(),
            save_time: None,
            cards: [Card::Empty; PAGE_SIZE],
            selection: Selection {
                page,
                ..Selection::default()
            },
            previous: None,
        };
        if let Some(rgba) = saving {
            menu.upload("current".into(), sample(rgba)?)?;
        }
        menu.read_page()?;
        Ok(menu)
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
            Err(e) => return Err(format!("E1 slot directory: {e}")),
        };
        self.cards.fill(Card::Empty);
        for i in 0..PAGE_SIZE {
            let id = self.selection.id(i);
            if !inventory.slot_bytes.contains_key(&id) {
                continue;
            }
            match Slot::load(&self.directory, Revision::E1, id) {
                Ok(slot) => {
                    self.upload(format!("preview{i}"), preview(slot.image()))?;
                    // 436A71..436AC8: curtain uses row zero, day is one-based.
                    self.cards[i] = Card::Saved {
                        time: slot.timestamp(),
                        curtain: slot.as_bytes()[0x9040],
                        day: slot.as_bytes()[0x903f],
                    };
                }
                Err(e) if e.kind() == io::ErrorKind::InvalidData => self.cards[i] = Card::Invalid,
                Err(e) => return Err(format!("E1 slot {id:02}: {e}")),
            }
        }
        Ok(())
    }

    pub(crate) fn take_slot(&mut self) -> Option<u32> {
        self.selection.confirmed.take()
    }

    pub(crate) fn tick(
        &mut self,
        _delta_ms: u32,
        input: &[RuntimeEvent],
        config: &mut Config,
    ) -> Result<(Option<Frame>, bool), String> {
        for event in input {
            let before = self.selection;
            match *event {
                RuntimeEvent::PointerMove { x, y } => {
                    self.selection.point(x, y, &self.cards, self.saving)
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
                    if self.selection.cancel() {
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
                    if self.selection.activate(&self.cards, self.saving) {
                        return Ok((None, true));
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
                RuntimeEvent::Wheel { delta_y, .. } if delta_y != 0.0 => {
                    self.selection.navigate(false, delta_y > 0.0);
                }
                _ => {}
            }
            if before.page != self.selection.page {
                self.read_page()?;
                config
                    .set_e1_page(self.selection.page as u8)
                    .map_err(|e| e.to_string())?;
            }
            if before.dialog != self.selection.dialog {
                self.save_time = (self.saving && self.selection.dialog.is_some()).then(local_time);
                break;
            }
        }
        if self.previous == Some(self.selection) && self.commands.is_empty() {
            return Ok((None, false));
        }
        self.draw();
        let frame = self
            .cpu
            .capture_frame(&self.commands)
            .map_err(|e| e.to_string())?;
        self.commands.clear();
        self.previous = Some(self.selection);
        Ok((Some(Arc::new(frame.bytes)), false))
    }

    fn draw(&mut self) {
        let c = &mut self.commands;
        c.push(SceneCommand::clear([0, 0, 0, 255]));
        sprite(c, "base", RectI::new(0, 0, 800, 600), 0, 0);
        let hover = self.selection.hover;
        for (p, &x) in PAGE_X.iter().enumerate() {
            if p == self.selection.page || hover == Some(Target::Page(p)) {
                sprite(c, "parts", RectI::new(p as i32 * 34, 186, 34, 34), x, 18);
            }
        }
        if hover == Some(Target::Exit) {
            sprite(c, "parts", RectI::new(204, 186, 60, 27), 724, 55);
        }
        for (i, card) in self.cards.iter().copied().enumerate() {
            let (x, y) = origin(i);
            let dialog = self.selection.dialog == Some(i);
            let active = dialog || (hover == Some(Target::Card(i)) && card.enabled(self.saving));
            sprite(
                c,
                "parts",
                RectI::new(0, if active { 0 } else { 93 }, 376, 93),
                x,
                y,
            );
            // FILE01..FILE60 in the manual. The loose installation supplies
            // number.bmp, not the packed vertical FilleNo lettering.
            let label = self.selection.id(i) as i32 + 1;
            digit(c, label / 10, x + 11, y + 30);
            digit(c, label % 10, x + 11, y + 46);
            if let Some(time) = self.save_time.filter(|_| dialog) {
                sprite(c, "current", RectI::new(0, 0, 100, 75), x + 32, y + 10);
                timestamp(c, time, x, y);
            } else if let Card::Saved { time, curtain, day } = card {
                sprite(
                    c,
                    &format!("preview{i}"),
                    RectI::new(0, 0, 100, 75),
                    x + 32,
                    y + 10,
                );
                timestamp(c, time, x, y);
                if curtain < 27 {
                    sprite(
                        c,
                        "curtain",
                        RectI::new(0, i32::from(curtain) * 15, 82, 15),
                        x + 192,
                        y + 36,
                    );
                }
                if (1..=52).contains(&day) {
                    sprite(
                        c,
                        "day",
                        RectI::new(0, i32::from(day - 1) * 15, 82, 15),
                        x + 274,
                        y + 36,
                    );
                }
            }
        }
        if self.selection.dialog.is_some() {
            sprite(c, "parts", RectI::new(0, 220, 370, 190), 216, 214);
            let button = match hover {
                Some(Target::Ok) => Some(0),
                Some(Target::Cancel) => Some(1),
                _ => None,
            };
            if let Some(i) = button {
                sprite(
                    c,
                    "parts",
                    RectI::new(i * 106, 410, 106, 44),
                    296 + i * 130,
                    320,
                );
            }
        }
    }
}

fn sprite(c: &mut Vec<SceneCommand>, id: &str, src: RectI, x: i32, y: i32) {
    c.push(SceneCommand::Sprite {
        id: format!("slot-{}", c.len()),
        texture_id: id.into(),
        source: Some(src),
        destination: RectI::new(x, y, src.width, src.height),
        opacity: 1.0,
        blend: BlendMode::Alpha,
    });
}

fn digit(c: &mut Vec<SceneCommand>, index: i32, x: i32, y: i32) {
    sprite(c, "number", RectI::new(index * 11, 0, 11, 15), x, y);
}

// 436650..436A57: 10 px pitch despite 11 px source cells; ':' sits one pixel higher.
fn timestamp(c: &mut Vec<SceneCommand>, time: SlotTime, x: i32, y: i32) {
    let year = i32::from(time.year);
    if (1000..10000).contains(&year) {
        digit(c, year / 1000, x + 196, y + 11);
    }
    digit(c, year / 100 % 10, x + 206, y + 11);
    for (offset, value) in [
        (216, year % 100),
        (246, i32::from(time.month)),
        (276, i32::from(time.day)),
        (307, i32::from(time.hour)),
        (334, i32::from(time.minute)),
    ] {
        digit(c, value / 10, x + offset, y + 11);
        digit(c, value % 10, x + offset + 10, y + 11);
    }
    digit(c, 10, x + 236, y + 11);
    digit(c, 10, x + 266, y + 11);
    digit(c, 11, x + 325, y + 10);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_sampling_keeps_stride_channels_and_last_row() {
        let mut front = vec![0; 800 * 600 * 4];
        let end = (592 * 800 + 792) * 4;
        front[end..end + 4].copy_from_slice(&[12, 23, 34, 0]);
        front[32..36].copy_from_slice(&[45, 56, 67, 78]);
        let native = native_thumbnail(&front).unwrap();
        assert_eq!(&native[4..8], &[67, 56, 45, 78]);
        assert_eq!(&native[29996..], &[34, 23, 12, 0]);
        assert_eq!(&preview(&native)[29996..], &[12, 23, 34, 255]);
        assert!(native_thumbnail(&front[1..]).is_err());
    }

    #[test]
    fn last_page_cancel_and_confirm_are_modal() {
        let mut s = Selection::default();
        let cards = [Card::Empty; PAGE_SIZE];
        s.point(762., 25., &cards, true);
        assert!(!s.activate(&cards, true));
        s.point(782., 587., &cards, true);
        assert!(!s.activate(&cards, true));
        assert_eq!(s.dialog, Some(9));
        s.point(645., 25., &cards, true);
        assert!(!s.activate(&cards, true));
        assert_eq!(s.page, 5);
        s.point(434., 326., &cards, true);
        assert!(!s.activate(&cards, true));
        assert_eq!(s.dialog, None);
        assert_eq!(s.confirmed, None);
        assert!(!s.activate(&cards, true));
        s.point(304., 326., &cards, true);
        assert!(s.activate(&cards, true));
        assert_eq!(s.confirmed, Some(59));
    }

    #[test]
    fn keyboard_cannot_load_empty_or_overwrite_invalid() {
        let mut cards = [Card::Empty; PAGE_SIZE];
        let mut s = Selection::default();
        s.navigate(false, true);
        assert!(!s.activate(&cards, false));
        assert_eq!(s.dialog, None);
        cards[0] = Card::Invalid;
        s.point(16., 83., &cards, true);
        assert_eq!(s.hover, None);
        s.navigate(false, true);
        assert!(!s.activate(&cards, true));
        assert_eq!(s.dialog, None);
    }
}
