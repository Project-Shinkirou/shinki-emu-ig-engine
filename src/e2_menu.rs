//! E2 system state 08: 46FE40, 471B50, 471EA0, 473C80, 474D00.
use crate::{Archive, render::surface};
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand, TextureFrame,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{path::Path, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Save,
    Load,
    History,
    Settings,
    Title,
    Exit,
    EndReplay,
    Close,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Page {
    #[default]
    Main,
    Leave,
    Confirm(Action),
}
#[derive(Default)]
struct Input {
    page: Page,
    hover: Option<usize>,
}
impl Input {
    fn rects(&self) -> &'static [(i32, i32, i32, i32)] {
        match self.page {
            Page::Main => &[
                (738, 200, 788, 222),
                (738, 238, 788, 260),
                (708, 276, 788, 298),
                (670, 316, 788, 338),
                (750, 352, 788, 374),
            ],
            Page::Leave => &[
                (308, 235, 488, 267),
                (308, 284, 488, 316),
                (520, 320, 575, 340),
            ],
            Page::Confirm(_) => &[(297, 293, 377, 323), (412, 293, 492, 323)],
        }
    }
    fn point(&mut self, x: f32, y: f32) {
        self.hover = self.rects().iter().position(|&(l, t, r, b)| {
            (l as f32..r as f32).contains(&x) && (t as f32..b as f32).contains(&y)
        });
    }
    fn select(&mut self, cancel: bool) -> Option<Action> {
        let i = if cancel { usize::MAX } else { self.hover? };
        self.hover = None;
        self.page = match (self.page, i) {
            (Page::Main, 0..=3) => {
                return Some(
                    [
                        Action::Save,
                        Action::Load,
                        Action::History,
                        Action::Settings,
                    ][i],
                );
            }
            (Page::Main, 4) => Page::Leave,
            (Page::Main, _) => return Some(Action::Close),
            (Page::Leave, 0) => Page::Confirm(Action::Title),
            (Page::Leave, 1) => Page::Confirm(Action::Exit),
            (Page::Leave, _) => Page::Main,
            (Page::Confirm(action), 0) => return Some(action),
            (Page::Confirm(Action::EndReplay), _) => return Some(Action::Close),
            (Page::Confirm(_), _) => Page::Leave,
        };
        None
    }
}

pub struct Menu {
    input: Input,
    cpu: HeadlessRenderer,
    commands: Vec<SceneCommand>,
    last: Option<(Page, Option<usize>)>,
    hover_ms: u32,
    replay_prompt: Option<(crate::render::Text, &'static str)>,
}
impl Menu {
    pub fn new(root: &Path) -> Result<Self, String> {
        let mut archive = Archive::open_images(root, "system.dat").map_err(|e| e.to_string())?;
        let mut commands = Vec::with_capacity(36);
        for (id, w, h) in [
            ("sys_m_base", 800, 600),
            ("sys_m_moji", 134, 600),
            ("sys_m_p01", 276, 270),
            ("sys_m_p02", 542, 342),
            ("exit_bg", 382, 146),
            ("exit_bg_02", 316, 142),
            ("exit_bg_03", 316, 142),
            ("exit_p", 609, 108),
            ("cancel", 228, 41),
            ("ok_button", 300, 100),
        ] {
            let frame: TextureFrame = archive
                .entry(format!("{id}.bmp").as_bytes())
                .and_then(|file| surface(file, w, h, false))
                .map_err(|e| format!("E2 menu {id}: {e}"))?;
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
                profile: "epsilon-system".into(),
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            input: Input::default(),
            cpu,
            commands,
            last: None,
            hover_ms: 0,
            replay_prompt: None,
        })
    }
    pub fn confirm_replay(&mut self, chinese: bool) -> Result<(), String> {
        self.input.page = Page::Confirm(Action::EndReplay);
        self.replay_prompt = Some((
            crate::render::Text::new(chinese)?,
            if chinese {
                "结束回放？"
            } else {
                "回想を終了しますか？"
            },
        ));
        Ok(())
    }
    pub fn input(&mut self, events: &[RuntimeEvent]) -> Option<Action> {
        for event in events {
            match event {
                RuntimeEvent::PointerMove { x, y } => self.input.point(*x, *y),
                RuntimeEvent::PointerButton {
                    button: PointerButton::Secondary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Escape,
                    state: KeyState::Pressed,
                    ..
                } => return self.input.select(true),
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                } => return self.input.select(false),
                RuntimeEvent::Key {
                    code,
                    state: KeyState::Pressed | KeyState::Repeated,
                    ..
                } => {
                    let n = self.input.rects().len();
                    self.input.hover = match code {
                        KeyCode::ArrowUp | KeyCode::ArrowLeft => {
                            Some((self.input.hover.unwrap_or(0) + n - 1) % n)
                        }
                        KeyCode::ArrowDown | KeyCode::ArrowRight => {
                            Some((self.input.hover.unwrap_or(n - 1) + 1) % n)
                        }
                        _ => self.input.hover,
                    };
                }
                _ => {}
            }
        }
        None
    }
    pub fn advance_hover(&mut self, elapsed: u32) {
        if self.last != Some((self.input.page, self.input.hover)) {
            self.hover_ms = 0;
        } else if self.input.page == Page::Main
            && self.input.hover.is_some()
            && self.hover_ms < 300
            && elapsed != 0
        {
            self.hover_ms = self.hover_ms.saturating_add(elapsed).min(300);
            self.last = None;
        }
    }
    pub fn frame(&mut self) -> Result<Option<Arc<Vec<u8>>>, String> {
        let Input { page, hover } = self.input;
        if self.last == Some((page, hover)) {
            return Ok(None);
        }
        self.last = Some((page, hover));
        let c = &mut self.commands;
        c.push(SceneCommand::clear([0, 0, 0, 255]));
        let mut part = |id: &str, sx, sy, w, h, x, y| {
            c.push(SceneCommand::Sprite {
                id: format!("{id}-{}", c.len()),
                texture_id: id.into(),
                source: Some(RectI::new(sx, sy, w, h)),
                destination: RectI::new(x, y, w, h),
                opacity: if id == "sys_m_p02" && sx == 107 {
                    (254 * self.hover_ms / 300) as f32 / 255.
                } else {
                    1.
                },
                blend: BlendMode::Alpha,
            })
        };
        if self.replay_prompt.is_none() {
            part("sys_m_base", 0, 0, 800, 600, 0, 0);
            part("sys_m_moji", 0, 0, 134, 600, 0, 0);
            part("sys_m_p01", 0, 0, 276, 270, 524, 330);
            for y in [228, 267, 307, 345] {
                part("sys_m_p02", 162, 228, 380, 4, 440, y);
            }
            for (i, (sy, h)) in [(0, 43), (43, 45), (88, 48), (136, 48), (184, 44)]
                .into_iter()
                .enumerate()
            {
                let active = page == Page::Main && hover == Some(i);
                let y = 190 + 38 * i as i32;
                part(
                    "sys_m_p02",
                    if active { 400 } else { 258 },
                    sy,
                    142,
                    h,
                    656,
                    y,
                );
                if active {
                    part(
                        "sys_m_p02",
                        107,
                        sy,
                        150,
                        h,
                        492 - (12 * self.hover_ms / 300) as i32,
                        y,
                    );
                }
            }
        }
        match page {
            Page::Main => {}
            Page::Leave => {
                part("exit_bg", 0, 0, 382, 146, 204, 205);
                part(
                    "exit_p",
                    if hover == Some(0) { 203 } else { 0 },
                    54,
                    203,
                    54,
                    296,
                    225,
                );
                part(
                    "exit_p",
                    if hover == Some(1) { 203 } else { 0 },
                    0,
                    203,
                    54,
                    296,
                    272,
                );
                part(
                    "cancel",
                    if hover == Some(2) { 76 } else { 0 },
                    0,
                    76,
                    41,
                    509,
                    309,
                );
            }
            Page::Confirm(action) => {
                if action != Action::EndReplay {
                    part(
                        if action == Action::Title {
                            "exit_bg_03"
                        } else {
                            "exit_bg_02"
                        },
                        0,
                        0,
                        316,
                        142,
                        237,
                        207,
                    );
                }
                part(
                    "ok_button",
                    if hover == Some(0) { 100 } else { 0 },
                    0,
                    100,
                    50,
                    287,
                    282,
                );
                part(
                    "ok_button",
                    if hover == Some(1) { 100 } else { 0 },
                    50,
                    100,
                    50,
                    403,
                    282,
                );
            }
        }
        if let Some((text, prompt)) = &mut self.replay_prompt {
            let x = 400 - 13 * prompt.chars().count() as i32;
            let layout = text.region(
                prompt.as_bytes(),
                encoding_rs::UTF_8,
                RectI::new(x, 225, 360, 40),
            )?;
            let frame = text
                .scene
                .frame_parts(&[layout], 1.)
                .map_err(|e| e.to_string())?;
            c.extend(frame.lifecycle);
            for layer in frame.layouts {
                c.extend(layer.commands);
            }
        }
        let frame = self.cpu.capture_frame(c).map_err(|e| e.to_string())?;
        c.clear();
        Ok(Some(Arc::new(frame.bytes)))
    }
}

#[test]
fn exit_requires_distinct_confirmation_and_cancel_preserves_session() {
    let mut input = Input::default();
    input.point(788., 352.);
    assert_eq!(input.select(false), None);
    assert_eq!(input.page, Page::Main);
    for (y, action) in [(235., Action::Title), (284., Action::Exit)] {
        input.point(750., 352.);
        assert_eq!(input.select(false), None);
        input.point(308., y);
        assert_eq!(input.select(false), None);
        assert_eq!(input.select(false), None);
        assert_eq!(input.select(true), None);
        input.point(308., y);
        input.select(false);
        input.point(297., 293.);
        assert_eq!(input.select(false), Some(action));
        input = Input::default();
    }
    for (y, action) in [
        (200., Action::Save),
        (238., Action::Load),
        (276., Action::History),
        (316., Action::Settings),
    ] {
        input.point(750., y);
        assert_eq!(input.select(false), Some(action));
    }
}

#[test]
fn replay_confirmation_never_enters_title_or_system_menu() {
    for (x, cancel, result) in [
        (297., false, Action::EndReplay),
        (412., false, Action::Close),
        (297., true, Action::Close),
    ] {
        let mut input = Input {
            page: Page::Confirm(Action::EndReplay),
            hover: None,
        };
        assert_eq!(input.select(false), None);
        input.point(x, 293.);
        assert_eq!(input.select(cancel), Some(result));
    }
}

#[test]
#[ignore = "requires local E2 system images"]
fn local_samples_e2_replay_confirmation() {
    let root =
        std::path::PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap()).join("恋狱 ～月狂病～");
    for chinese in [false, true] {
        let mut menu = Menu::new(&root).unwrap();
        menu.confirm_replay(chinese).unwrap();
        let base = menu.frame().unwrap().unwrap();
        let band = |y: usize| &base[y * 800 * 4..(y + 40) * 800 * 4];
        assert!(band(225).as_chunks::<4>().0.iter().any(|p| p[0] > 100));
        menu.input.point(300., 300.);
        let hover = menu.frame().unwrap().unwrap();
        assert!(hover[290 * 3200..320 * 3200] != base[290 * 3200..320 * 3200]);
        assert!(&hover[225 * 3200..265 * 3200] == band(225));
    }
}
