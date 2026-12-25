//! E1 extras: replay 4bfa90, CG 4b9940, music 4bd040.
use crate::render::image_asset;
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use system_epsilon::{
    Revision,
    e1_extras::{Catalog, PAGE, PAGES, ROWS, SCENES, TRACKS},
    save::Config,
};

type Frame = Arc<Vec<u8>>;
type Commands = Vec<SceneCommand>;
const THEME: usize = 20; // 4bcff1
const FADE: u32 = 500;

pub(crate) enum Action {
    Music(Vec<u8>),
    StopMusic,
    Replay { script: Vec<u8>, flag: u8 },
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Cg,
    Scene,
    Music,
}
const TABS: [Tab; 3] = [Tab::Cg, Tab::Scene, Tab::Music];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Tab(usize),
    Page(usize),
    Item(usize),
    Player(usize),
    Close,
}

struct Viewer {
    row: usize,
    column: usize,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    dragging: bool,
    moved: bool,
}

pub(crate) struct Menu {
    root: PathBuf,
    catalog: Catalog,
    cpu: HeadlessRenderer,
    commands: Commands,
    unlocked: [u16; ROWS],
    scenes: [bool; SCENES],
    muted: bool,
    tab: Tab,
    page: usize,
    track: usize,
    playing: bool,
    viewer: Option<Viewer>,
    pointer: (i32, i32),
    hover: Option<Hit>,
    fade: u32,
    replay: Option<(usize, u32, Frame)>,
    dirty: bool,
    start_theme: bool,
}

fn grid(i: usize) -> (i32, i32) {
    (16 + 196 * (i % 4) as i32, 80 + 151 * (i / 4) as i32)
}

fn song(i: usize) -> (i32, i32) {
    (26 + 397 * (i / 13) as i32, 67 + 31 * (i % 13) as i32)
}

fn inside((x, y): (i32, i32), (l, t): (i32, i32), w: i32, h: i32) -> bool {
    (l..l + w).contains(&x) && (t..t + h).contains(&y)
}

fn sprite(c: &mut Commands, id: &str, src: RectI, x: i32, y: i32) {
    c.push(SceneCommand::Sprite {
        id: format!("{id}-{}", c.len()),
        texture_id: id.into(),
        source: Some(src),
        destination: RectI::new(x, y, src.width, src.height),
        opacity: 1.0,
        blend: BlendMode::Alpha,
    });
}

impl Menu {
    pub(crate) fn new(root: &Path, config: &Config, mode: u8) -> Result<Self, String> {
        let tab = match mode {
            0x0e => Tab::Scene,
            0x0f => Tab::Cg,
            0x10 => Tab::Music,
            _ => return Err(format!("invalid E1 extras mode {mode:#x}")),
        };
        if config.revision() != Revision::E1 {
            return Err("E1 extras require E1 progress".into());
        }
        let catalog = Catalog::load(root)?;
        let mut unlocked = [0; ROWS];
        for (row, mask) in unlocked.iter_mut().enumerate() {
            for column in 0..catalog.row(row).len() {
                if config.gallery(row, column).map_err(|e| e.to_string())? {
                    *mask |= 1 << column;
                }
            }
        }
        let mut scenes = [false; SCENES];
        for (i, seen) in scenes.iter_mut().enumerate() {
            *seen = config.global(0, i).map_err(|e| e.to_string())?;
        }
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: 800,
                height: 600,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: "epsilon-e1-extras".into(),
            })
            .map_err(|e| e.to_string())?;
        let mut menu = Self {
            root: root.into(),
            catalog,
            cpu,
            commands: Vec::new(),
            unlocked,
            scenes,
            muted: config.as_bytes()[0x28] != 0,
            tab,
            page: config
                .e1_gallery_page()
                .map_err(|_| "invalid E1 gallery page")?,
            track: THEME,
            playing: true,
            viewer: None,
            pointer: (0, 0),
            hover: None,
            fade: 0,
            replay: None,
            dirty: true,
            start_theme: true,
        };
        menu.load_tab()?;
        Ok(menu)
    }

    fn upload(&mut self, id: &str, name: &str, min: (u32, u32)) -> Result<(u32, u32), String> {
        let frame =
            image_asset(&self.root, name, None).map_err(|e| format!("E1 extras {name}: {e}"))?;
        let size = (frame.width, frame.height);
        if size.0 < min.0 || size.1 < min.1 {
            return Err(format!("undersized E1 extras image {name}"));
        }
        self.commands.push(SceneCommand::UploadTexture {
            resource_id: id.into(),
            frame,
        });
        Ok(size)
    }

    fn load_tab(&mut self) -> Result<(), String> {
        let name = match self.tab {
            Tab::Cg => "cg",
            Tab::Scene => "scene",
            Tab::Music => "music",
        };
        self.upload("base", &format!("system/{name}_base.bmp"), (800, 600))?;
        let h = if self.tab == Tab::Music { 163 } else { 233 };
        self.upload("parts", &format!("system/{name}_p.bmp"), (384, h))?;
        match self.tab {
            Tab::Cg => {
                self.upload("digits", "system/cg_num02.bmp", (176, 16))?;
                self.load_page(self.page)?;
            }
            Tab::Scene => {
                self.upload("sheet", "system/sam_scene01.bmp", (720, 405))?;
            }
            Tab::Music => {
                self.upload("sheet", "system/music_p2.bmp", (700, 397))?;
            }
        }
        self.fade = 0;
        self.dirty = true;
        self.hover = None;
        Ok(())
    }

    pub(crate) fn remember_page(&self, config: &mut Config) -> Result<(), String> {
        config
            .remember_e1_gallery_page(self.page)
            .map_err(|_| "invalid E1 gallery page".into())
    }

    fn load_page(&mut self, page: usize) -> Result<(), String> {
        self.upload(
            "sheet",
            &format!("system/sam_{:02}.bmp", page + 1),
            (720, 405),
        )?;
        self.page = page;
        self.hover = self.hit();
        self.dirty = true;
        Ok(())
    }

    fn count(&self) -> usize {
        match self.tab {
            Tab::Cg => PAGE.min(ROWS - self.page * PAGE),
            Tab::Scene => SCENES,
            Tab::Music => TRACKS,
        }
    }

    fn enabled(&self, i: usize) -> bool {
        match self.tab {
            Tab::Cg => self.unlocked[self.page * PAGE + i] != 0,
            Tab::Scene => self.scenes[i],
            Tab::Music => true,
        }
    }

    fn hit(&self) -> Option<Hit> {
        let p = self.pointer;
        if inside(p, (732, 22), 60, 26) {
            return Some(Hit::Close);
        }
        for (i, &tab) in TABS.iter().enumerate() {
            if tab != self.tab && inside(p, (382 + 141 * i as i32, 572), 128, 20) {
                return Some(Hit::Tab(i));
            }
        }
        if self.tab == Tab::Cg {
            for i in 0..PAGES {
                if i != self.page && inside(p, (508 + 24 * i as i32, 25), 20, 20) {
                    return Some(Hit::Page(i));
                }
            }
        }
        if self.tab == Tab::Music {
            for i in 0..3 {
                if inside(p, (224 + 110 * i as i32, 498), 95, 35) {
                    return Some(Hit::Player(i));
                }
            }
        }
        (0..self.count())
            .find(|&i| {
                self.enabled(i)
                    && if self.tab == Tab::Music {
                        inside(p, song(i), 350, 25)
                    } else {
                        inside(p, grid(i), 180, 135)
                    }
            })
            .map(Hit::Item)
    }

    fn show(&mut self, row: usize, start: usize) -> Result<(), String> {
        let remaining = self.unlocked[row] & (u16::MAX << start);
        if remaining == 0 {
            self.viewer = None;
            self.hover = self.hit();
        } else {
            let column = remaining.trailing_zeros() as usize;
            let name =
                std::str::from_utf8(&self.catalog.row(row)[column]).map_err(|e| e.to_string())?;
            let (width, height) = self.upload("cg", &format!("bmp/{name}"), (1, 1))?;
            self.viewer = Some(Viewer {
                row,
                column,
                width,
                height,
                x: 0,
                y: 0,
                dragging: false,
                moved: false,
            });
        }
        self.dirty = true;
        Ok(())
    }

    fn audio(&self) -> Action {
        if self.playing && !self.muted {
            Action::Music(self.catalog.track(self.track).to_vec())
        } else {
            Action::StopMusic
        }
    }

    fn activate(&mut self) -> Result<Option<Action>, String> {
        if let Some(v) = &self.viewer {
            self.show(v.row, v.column + 1)?;
            return Ok(None);
        }
        let Some(hit) = self.hover else {
            return Ok(None);
        };
        self.dirty = true;
        match hit {
            Hit::Close => return Ok(Some(Action::Close)),
            Hit::Tab(i) => {
                self.tab = TABS[i];
                self.load_tab()?;
                if self.tab != Tab::Music && (!self.playing || self.track != THEME) {
                    self.playing = true;
                    self.track = THEME;
                    return Ok(Some(self.audio()));
                }
            }
            Hit::Page(i) => self.load_page(i)?,
            Hit::Item(i) => match self.tab {
                Tab::Cg => self.show(self.page * PAGE + i, 0)?,
                Tab::Scene => {
                    self.replay = Some((i, 0, self.draw()?));
                    self.dirty = false;
                }
                Tab::Music => {
                    self.track = i;
                    self.playing = true;
                    return Ok(Some(self.audio()));
                }
            },
            Hit::Player(i) => {
                match i {
                    0 => self.track = (self.track + TRACKS - 1) % TRACKS,
                    1 => self.playing = !self.playing,
                    _ => self.track = (self.track + 1) % TRACKS,
                }
                if self.playing || i == 1 {
                    return Ok(Some(self.audio()));
                }
            }
        }
        Ok(None)
    }

    fn navigate(&mut self, step: i32) {
        let n = self.count() as i32;
        let mut at = match self.hover {
            Some(Hit::Item(i)) => i as i32,
            _ => {
                if step > 0 {
                    -step
                } else {
                    n - 1 - step
                }
            }
        };
        for _ in 0..n {
            at = (at + step).rem_euclid(n);
            if self.enabled(at as usize) {
                self.hover = Some(Hit::Item(at as usize));
                self.dirty = true;
                break;
            }
        }
    }

    pub(crate) fn tick(
        &mut self,
        ms: u32,
        input: &[RuntimeEvent],
    ) -> Result<(Option<Frame>, Option<Action>), String> {
        // 4C1B50: the gallery track stops and the replay flag changes only at black.
        if let Some((index, elapsed, source)) = &mut self.replay {
            let end = if crate::extras::Menu::skip_transition(input) {
                FADE
            } else {
                elapsed.saturating_add(ms).min(FADE)
            };
            if *elapsed == end {
                return Ok((None, None));
            }
            *elapsed = end;
            let frame = crate::extras::Menu::replay_frame(source, end);
            if end < FADE {
                return Ok((Some(frame), None));
            }
            let (script, flag) = self.catalog.scene(*index);
            self.replay = None;
            self.fade = 0;
            self.start_theme = true;
            self.dirty = true;
            return Ok((
                Some(frame),
                Some(Action::Replay {
                    script: script.to_vec(),
                    flag,
                }),
            ));
        }
        let mut action = if std::mem::take(&mut self.start_theme) {
            Some(self.audio())
        } else {
            None
        };
        if self.fade < FADE {
            self.fade = self.fade.saturating_add(ms).min(FADE);
            self.dirty = true;
        }
        for event in input {
            match *event {
                RuntimeEvent::PointerMove { x, y } => {
                    let old = self.pointer;
                    self.pointer = (x as i32, y as i32);
                    if let Some(v) = &mut self.viewer {
                        if v.dragging && old != self.pointer {
                            v.x = (v.x + old.0 - self.pointer.0)
                                .clamp(0, v.width.saturating_sub(800) as i32);
                            v.y = (v.y + old.1 - self.pointer.1)
                                .clamp(0, v.height.saturating_sub(600) as i32);
                            v.moved = true;
                            self.dirty = true;
                        }
                    } else {
                        let hit = self.hit();
                        self.dirty |= self.hover != hit;
                        self.hover = hit;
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
                    if self.viewer.take().is_none() {
                        return Ok((None, Some(Action::Close)));
                    }
                    self.hover = self.hit();
                    self.dirty = true;
                }
                RuntimeEvent::WindowFocused { focused: false } => {
                    if let Some(v) = &mut self.viewer {
                        v.dragging = false;
                    }
                }
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Released,
                } => {
                    if let Some(v) = &mut self.viewer
                        && v.dragging
                    {
                        v.dragging = false;
                        if !v.moved {
                            let (row, next) = (v.row, v.column + 1);
                            self.show(row, next)?;
                        }
                    }
                }
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed,
                }
                | RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::Space | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                } => {
                    if self.fade < FADE {
                        self.fade = FADE;
                        continue;
                    }
                    if let Some(v) = &mut self.viewer
                        && (v.width > 800 || v.height > 600)
                        && matches!(event, RuntimeEvent::PointerButton { .. })
                    {
                        v.dragging = true;
                        v.moved = false;
                        continue;
                    }
                    if let Some(next) = self.activate()? {
                        action = Some(next);
                        break;
                    }
                    if let Some((_, _, frame)) = &self.replay {
                        return Ok((Some(Arc::clone(frame)), action));
                    }
                }
                RuntimeEvent::Wheel { delta_y, .. }
                    if self.viewer.is_none() && self.tab == Tab::Cg && delta_y != 0.0 =>
                {
                    let step = if delta_y > 0.0 { PAGES - 1 } else { 1 };
                    self.load_page((self.page + step) % PAGES)?;
                }
                RuntimeEvent::Key {
                    code,
                    state: KeyState::Pressed | KeyState::Repeated,
                    ..
                } if self.viewer.is_none() => {
                    let (dx, dy) = if self.tab == Tab::Music {
                        (13, 1)
                    } else {
                        (1, 4)
                    };
                    match code {
                        KeyCode::ArrowLeft => self.navigate(-dx),
                        KeyCode::ArrowRight => self.navigate(dx),
                        KeyCode::ArrowUp => self.navigate(-dy),
                        KeyCode::ArrowDown => self.navigate(dy),
                        KeyCode::PageUp if self.tab == Tab::Cg => {
                            self.load_page((self.page + PAGES - 1) % PAGES)?
                        }
                        KeyCode::PageDown if self.tab == Tab::Cg => {
                            self.load_page((self.page + 1) % PAGES)?
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        let frame = if self.dirty { Some(self.draw()?) } else { None };
        self.dirty = false;
        Ok((frame, action))
    }

    fn draw(&mut self) -> Result<Frame, String> {
        let count = self.count();
        let c = &mut self.commands;
        if let Some(v) = &self.viewer {
            c.push(SceneCommand::rect(
                "background",
                0,
                0,
                800,
                600,
                [0, 0, 0, 255],
            ));
            let w = v.width.min(800);
            let h = v.height.min(600);
            sprite(
                c,
                "cg",
                RectI::new(v.x, v.y, w, h),
                400 - w as i32 / 2,
                300 - h as i32 / 2,
            );
        } else {
            sprite(c, "base", RectI::new(0, 0, 800, 600), 0, 0);
            match self.tab {
                Tab::Music => music(c, self.track, self.playing, self.hover),
                Tab::Cg | Tab::Scene => {
                    for i in 0..count {
                        let (x, y) = grid(i);
                        let row = self.page * PAGE + i;
                        let enabled = if self.tab == Tab::Cg {
                            self.unlocked[row] != 0
                        } else {
                            self.scenes[i]
                        };
                        if !enabled {
                            sprite(c, "parts", RectI::new(0, 98, 180, 135), x, y);
                            continue;
                        }
                        sprite(
                            c,
                            "sheet",
                            RectI::new(180 * (i % 4) as i32, 135 * (i / 4) as i32, 180, 135),
                            x,
                            y,
                        );
                        if self.tab == Tab::Cg {
                            let seen = self.unlocked[row].count_ones() as i32;
                            let total = self.catalog.row(row).len() as i32;
                            sprite(c, "parts", RectI::new(136, 74, 40, 18), x + 140, y);
                            for (dx, digit) in [(140, seen % 10), (152, 10), (164, total % 10)] {
                                sprite(
                                    c,
                                    "digits",
                                    RectI::new(digit * 16, 0, 16, 16),
                                    x + dx,
                                    y + 2,
                                );
                            }
                        }
                        if self.hover == Some(Hit::Item(i)) {
                            sprite(c, "parts", RectI::new(180, 74, 184, 139), x - 2, y - 2);
                        }
                    }
                    if self.tab == Tab::Cg {
                        for i in 0..PAGES {
                            if i == self.page || self.hover == Some(Hit::Page(i)) {
                                sprite(
                                    c,
                                    "parts",
                                    RectI::new(34 * i as i32, 0, 34, 34),
                                    501 + 24 * i as i32,
                                    18,
                                );
                            }
                        }
                    }
                }
            }
            let music = self.tab == Tab::Music;
            let top = if music { 0 } else { 34 };
            for (i, &tab) in TABS.iter().enumerate() {
                let x = 382 + 141 * i as i32;
                sprite(c, "parts", RectI::new(128 * i as i32, top, 128, 20), x, 572);
                if tab == self.tab {
                    sprite(
                        c,
                        "parts",
                        RectI::new(128 * i as i32, top + 20, 128, 20),
                        x,
                        572,
                    );
                } else if self.hover == Some(Hit::Tab(i)) {
                    sprite(c, "parts", RectI::new(0, top + 40, 132, 24), x - 2, 570);
                }
            }
            if self.hover == Some(Hit::Close) {
                let src = if music {
                    RectI::new(132, 40, 60, 24)
                } else {
                    RectI::new(306, 0, 60, 26)
                };
                sprite(c, "parts", src, 732, 22);
            }
        }
        if self.fade < FADE {
            c.push(SceneCommand::rect(
                "fade",
                0,
                0,
                800,
                600,
                [0, 0, 0, (255 - self.fade * 255 / FADE) as u8],
            ));
        }
        let frame = self.cpu.capture_frame(c).map_err(|e| e.to_string())?;
        c.clear();
        Ok(Arc::new(frame.bytes))
    }
}

fn music(c: &mut Commands, track: usize, playing: bool, hover: Option<Hit>) {
    let (x, y) = song(track);
    sprite(
        c,
        "sheet",
        RectI::new((track / 13) as i32 * 350, y - 67, 350, 25),
        x,
        y,
    );
    if let Some(Hit::Item(i)) = hover
        && i != track
    {
        let (x, y) = song(i);
        sprite(c, "parts", RectI::new(0, 134, 354, 29), x - 2, y - 2);
    }
    for i in 0..3 {
        let sx = if i == 1 && !playing {
            285
        } else {
            95 * i as i32
        };
        let sy = if hover == Some(Hit::Player(i)) {
            99
        } else {
            64
        };
        sprite(
            c,
            "parts",
            RectI::new(sx, sy, 95, 35),
            224 + 110 * i as i32,
            498,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gutters_and_exclusive_edges_do_not_select_neighbors() {
        assert!(inside((195, 214), grid(0), 180, 135));
        assert!(!inside((196, 214), grid(0), 180, 135));
        assert!(!inside((211, 215), grid(1), 180, 135));
        assert!(inside((423, 67), song(13), 350, 25));
        assert!(!inside((423, 92), song(13), 350, 25));
    }
}

#[test]
fn replay_fades_the_original_selection_without_changing_alpha() {
    let source = [255, 128, 64, 255, 0, 255, 0, 48];
    let frame = |ms| crate::extras::Menu::replay_frame(&source, ms);
    assert_eq!(frame(0).as_slice(), source);
    assert_eq!(
        frame(FADE / 2).as_slice(),
        [128, 64, 32, 255, 0, 128, 0, 48]
    );
    assert_eq!(frame(FADE).as_slice(), [0, 0, 0, 255, 0, 0, 0, 48]);
}
