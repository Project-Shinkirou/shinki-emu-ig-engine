//! Native E2 extra states: 0e replay, 0f CG (477400), 10 music.
use crate::{Archive, render::surface};
use roukaku_media_core::{
    BlendMode, CpuRendererProvider, HeadlessRenderer, RectI, RenderTargetFormat,
    Renderer2DProvider, RendererCreateRequest, SceneCommand, TextureFrame,
};
use shinki_emu_sdk::runtime::{KeyCode, KeyState, PointerButton, RuntimeEvent};
use std::{io::Read, path::Path, sync::Arc};
use system_epsilon::{
    Revision,
    extras::{Catalog, ROWS, SCENES, TRACKS},
    save::Config,
};

type Frame = Arc<Vec<u8>>;
type Commands = Vec<SceneCommand>;

pub(crate) enum Action {
    Music(Vec<u8>),
    StopMusic,
    Replay(Vec<u8>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Cg,
    Scene,
    Music,
}

impl Tab {
    fn pages(self) -> usize {
        match self {
            Self::Cg => ROWS / 20,
            Self::Scene => 1,
            Self::Music => TRACKS.div_ceil(18),
        }
    }
    fn base(self) -> &'static str {
        match self {
            Self::Cg => "cg_base",
            Self::Scene => "scene_base",
            Self::Music => "music_base",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    Tab(Tab),
    Page(usize),
    Item(usize),
    Player(usize),
    Exit,
}

const TABS: [(Tab, i32, u32, i32); 3] = [
    (Tab::Cg, 15, 74, 0),
    (Tab::Scene, 90, 84, 74),
    (Tab::Music, 174, 112, 158),
];

struct Viewer {
    row: usize,
    column: usize,
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    dragging: bool,
}

// 47bd01 initializes the cursor to 3. Its table pointer is the same cue
// compared by all three initializers (478123, 47c67b and 47fd57).
const THEME: usize = 3;

pub(crate) struct Menu {
    catalog: Catalog,
    system: Archive,
    images: Archive,
    cpu: HeadlessRenderer,
    commands: Commands,
    tab: Tab,
    page: usize,
    loaded_page: Option<usize>,
    viewer: Option<Viewer>,
    hover: Option<Hit>,
    pointer: (i32, i32),
    playing: Option<usize>,
    cursor: usize,
    resume_theme: bool,
    action: Option<Action>,
    cue: Option<&'static str>,
    replay_fade: Option<(usize, u32)>,
    exit_pulse: Option<u32>,
    fade: u32,
    last: Option<Frame>,
    crossfade: bool,
    dirty: bool,
}

fn upload(
    c: &mut Commands,
    archive: &mut Archive,
    id: &str,
    name: &str,
    w: u32,
    h: u32,
) -> Result<(), String> {
    let frame = archive
        .entry(name.as_bytes())
        .and_then(|input| surface(input, w, h, false))
        .map_err(|e| format!("E2 extras {name}: {e}"))?;
    c.push(SceneCommand::UploadTexture {
        resource_id: id.into(),
        frame,
    });
    Ok(())
}

fn draw(c: &mut Commands, id: &str, src: RectI, x: i32, y: i32) {
    c.push(SceneCommand::Sprite {
        id: format!("{id}-{}", c.len()),
        texture_id: id.into(),
        source: Some(src),
        destination: RectI::new(x, y, src.width, src.height),
        opacity: 1.0,
        blend: BlendMode::Alpha,
    });
}

fn number(c: &mut Commands, n: usize, x: i32, y: i32) {
    if n >= 10 {
        number(c, n / 10, x - 8, y);
    }
    draw(c, "digits", RectI::new((n % 10 * 8) as i32, 0, 8, 11), x, y);
}

fn grid(i: usize) -> (i32, i32) {
    (12 + (i % 5) as i32 * 158, 114 + (i / 5) as i32 * 118)
}
fn track(i: usize) -> (i32, i32) {
    (25 + (i / 9) as i32 * 380, 130 + (i % 9) as i32 * 52)
}

impl Menu {
    pub(crate) fn new(root: &Path, config: &Config) -> Result<Self, String> {
        if config.revision() != Revision::E2 {
            return Err("E2 extras require E2 config".into());
        }
        let catalog = Catalog::load(root)?;
        let mut system = Archive::open_images(root, "system.dat").map_err(|e| e.to_string())?;
        let images = Archive::open_images(root, "bmp.dat").map_err(|e| e.to_string())?;
        let mut commands = Vec::with_capacity(180);
        for tab in [Tab::Cg, Tab::Scene, Tab::Music] {
            upload(
                &mut commands,
                &mut system,
                tab.base(),
                &format!("{}.bmp", tab.base()),
                800,
                600,
            )?;
        }
        for (id, name, w, h) in [
            ("parts", "extra_p.bmp", 400, 260),
            ("digits", "page0-9.bmp", 88, 11),
            ("scene", "sam_scene01.bmp", 710, 318),
            ("bar", "music_bar.bmp", 367, 111),
            ("drop", "music_drop.bmp", 382, 53),
            ("names", "music_name_02.bmp", 1101, 370),
        ] {
            upload(&mut commands, &mut system, id, name, w, h)?;
        }
        let cpu = CpuRendererProvider
            .create(RendererCreateRequest {
                width: 800,
                height: 600,
                format: RenderTargetFormat::Rgba8Srgb,
                profile: "epsilon-extras".into(),
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            catalog,
            system,
            images,
            cpu,
            commands,
            tab: Tab::Cg,
            page: 0,
            loaded_page: None,
            viewer: None,
            hover: None,
            pointer: (-1, -1),
            playing: None,
            cursor: THEME,
            resume_theme: true,
            cue: None,
            action: None,
            replay_fade: None,
            exit_pulse: None,
            fade: 0,
            last: None,
            crossfade: false,
            dirty: true,
        })
    }

    pub(crate) fn take_selection_sound(&mut self) -> Option<&'static str> {
        self.cue.take()
    }

    pub(crate) fn take_action(&mut self) -> Option<Action> {
        self.action.take()
    }

    fn count(&self) -> usize {
        match self.tab {
            Tab::Cg => 20,
            Tab::Scene => SCENES,
            Tab::Music => (TRACKS - 18 * self.page).min(18),
        }
    }

    fn unlocked(&self, config: &Config, i: usize) -> bool {
        match self.tab {
            Tab::Cg => {
                let row = self.page * 20 + i;
                (0..self.catalog.row(row).len())
                    .any(|j| config.gallery(row, j).expect("bounded E2 gallery index"))
            }
            Tab::Scene => config.global(0, i).expect("bounded E2 scene index"),
            Tab::Music => true,
        }
    }

    fn hit(&self, config: &Config) -> Option<Hit> {
        let (x, y) = self.pointer;
        let inside = |l, t, w, h| x >= l && x < l + w && y >= t && y < t + h;
        if inside(730, 90, 50, 18) {
            return Some(Hit::Exit);
        }
        for (tab, left, width, _) in TABS {
            if inside(left, 80, width as i32, 26) {
                return Some(Hit::Tab(tab));
            }
        }
        if self.tab != Tab::Scene {
            for i in 0..self.tab.pages() {
                if inside(703 - (self.tab.pages() - i) as i32 * 23, 22, 23, 23) {
                    return Some(Hit::Page(i));
                }
            }
        }
        if self.tab == Tab::Music {
            for i in 0..3 {
                if inside(688 + 32 * i as i32, 46, 23, 42) {
                    return Some(Hit::Player(i));
                }
            }
        }
        for i in 0..self.count() {
            let over = if self.tab == Tab::Music {
                let (l, t) = track(i);
                inside(l, t, 367, 37)
            } else {
                let (l, t) = grid(i);
                inside(l, t, 142, 106)
            };
            if over && self.unlocked(config, i) {
                return Some(Hit::Item(i));
            }
        }
        None
    }

    fn show(&mut self, config: &Config, row: usize, start: usize) -> Result<(), String> {
        self.transition()?;
        let entries = self.catalog.row(row);
        self.dirty = true;
        let Some(column) = (start..entries.len())
            .find(|&i| config.gallery(row, i).expect("bounded E2 gallery index"))
        else {
            self.viewer = None;
            return Ok(());
        };
        let mut input = self
            .images
            .entry(&entries[column])
            .map_err(|e| e.to_string())?;
        let mut head = [0; 26];
        input.read_exact(&mut head).map_err(|e| e.to_string())?;
        let width = u32::from_le_bytes(head[18..22].try_into().unwrap());
        let height = u32::from_le_bytes(head[22..26].try_into().unwrap());
        let frame = surface(head.as_slice().chain(input), width, height, false)
            .map_err(|e| format!("E2 CG {row}:{column}: {e}"))?;
        self.commands.push(SceneCommand::UploadTexture {
            resource_id: "view".into(),
            frame,
        });
        self.viewer = Some(Viewer {
            row,
            column,
            width,
            height,
            x: 0,
            y: 0,
            dragging: false,
        });
        Ok(())
    }

    fn play(&mut self, i: usize) {
        self.cursor = i;
        self.playing = Some(i);
        self.page = i / 18;
        self.action = Some(Action::Music(self.catalog.track(i).to_vec()));
    }

    // States 5 and 7 dissolve from the last presented surface, not black.
    fn transition(&mut self) -> Result<(), String> {
        if let Some(last) = self.last.take() {
            let frame = TextureFrame::from_vec(800, 600, Arc::unwrap_or_clone(last))
                .map_err(|e| e.to_string())?;
            self.commands.push(SceneCommand::UploadTexture {
                resource_id: "previous".into(),
                frame,
            });
            self.crossfade = true;
        }
        self.fade = 0;
        self.dirty = true;
        Ok(())
    }

    fn exit(&mut self) -> bool {
        if self.playing.take().is_some() {
            self.action = Some(Action::StopMusic);
        }
        true
    }

    fn activate(&mut self, config: &Config) -> Result<bool, String> {
        if let Some(v) = &self.viewer {
            self.show(config, v.row, v.column + 1)?;
            return Ok(false);
        }
        self.dirty = true;
        if self.tab == Tab::Scene {
            self.cue = match self.hover {
                Some(Hit::Exit) => Some("sys_010"),
                Some(Hit::Tab(Tab::Music | Tab::Cg)) => Some("sys_a002"),
                Some(Hit::Item(i)) if self.unlocked(config, i) => Some("sys_g004"),
                _ => None,
            };
        }
        match self.hover {
            Some(Hit::Exit) if self.tab == Tab::Scene => self.exit_pulse = Some(0),
            Some(Hit::Exit) => return Ok(self.exit()),
            Some(Hit::Tab(tab)) if tab != self.tab => {
                self.resume_theme = self.playing != Some(THEME);
                self.tab = tab;
                self.page = 0;
                self.transition()?;
            }
            Some(Hit::Page(page)) => self.page = page,
            Some(Hit::Item(i)) if self.unlocked(config, i) => match self.tab {
                Tab::Cg => self.show(config, self.page * 20 + i, 0)?,
                Tab::Scene => {
                    self.replay_fade = Some((i, 0));
                }
                Tab::Music => self.play(self.page * 18 + i),
            },
            Some(Hit::Player(1)) => {
                self.playing = None;
                self.action = Some(Action::StopMusic);
            }
            Some(Hit::Player(i)) => {
                self.play((self.cursor + if i == 0 { TRACKS - 1 } else { 1 }) % TRACKS);
            }
            _ => {}
        }
        Ok(false)
    }

    fn move_page(&mut self, back: bool) {
        let n = self.tab.pages();
        self.page = (self.page + if back { n - 1 } else { 1 }) % n;
        self.hover = None;
        self.dirty = true;
    }

    fn navigate(&mut self, config: &Config, delta: i32) {
        let count = self.count() as i32;
        let mut i = match self.hover {
            Some(Hit::Item(i)) => i as i32,
            _ => {
                if delta < 0 {
                    0
                } else {
                    -1
                }
            }
        };
        for _ in 0..count {
            i = (i + delta).rem_euclid(count);
            if self.unlocked(config, i as usize) {
                self.hover = Some(Hit::Item(i as usize));
                self.dirty = true;
                break;
            }
        }
    }

    pub(crate) fn skip_transition(input: &[RuntimeEvent]) -> bool {
        input.iter().any(|event| {
            matches!(
                event,
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Pressed
                } | RuntimeEvent::Key {
                    code: KeyCode::Enter | KeyCode::Space | KeyCode::NumpadEnter,
                    state: KeyState::Pressed,
                    ..
                }
            )
        })
    }

    pub(crate) fn replay_frame(source: &[u8], ms: u32) -> Frame {
        let mut bytes = source.to_vec();
        let remaining = 255 - ms * 255 / 500;
        for pixel in bytes.as_chunks_mut::<4>().0 {
            for channel in &mut pixel[..3] {
                *channel = (u32::from(*channel) * remaining / 255) as u8;
            }
        }
        Arc::new(bytes)
    }

    pub(crate) fn tick(
        &mut self,
        elapsed_ms: u32,
        input: &[RuntimeEvent],
        config: &mut Config,
    ) -> Result<(Option<Frame>, bool), String> {
        // 4803B0 snapshots the selection. 481370 starts the script only
        // after effect 39 reaches black, while the gallery music continues.
        let input = if let Some(ms) = &mut self.exit_pulse {
            *ms = ms.saturating_add(elapsed_ms);
            if *ms >= 300 || Self::skip_transition(input) {
                return Ok((None, self.exit()));
            }
            self.dirty = true;
            &[][..]
        } else {
            input
        };
        if let Some((index, elapsed)) = self.replay_fade {
            let ms = if Self::skip_transition(input) {
                500
            } else {
                elapsed.saturating_add(elapsed_ms).min(500)
            };
            if ms == elapsed {
                return Ok((None, false));
            }
            let bytes = Self::replay_frame(
                self.last.as_ref().ok_or("missing replay selection frame")?,
                ms,
            );
            if ms == 500 {
                self.replay_fade = None;
                self.playing = None;
                self.resume_theme = true;
                self.action = Some(Action::Replay(self.catalog.scene(index).to_vec()));
                self.fade = 0;
                self.crossfade = false;
                self.dirty = true;
            } else {
                self.replay_fade = Some((index, ms));
            }
            return Ok((Some(bytes), false));
        }
        if self.resume_theme {
            self.resume_theme = false;
            if config.as_bytes()[0x1e] != 1 {
                self.play(THEME);
            } else if self.playing.take().is_some() {
                self.action = Some(Action::StopMusic);
            }
        }
        if self.fade < 1000 {
            self.fade = self.fade.saturating_add(elapsed_ms).min(1000);
            self.dirty = true;
        }
        for event in input {
            let previous_hover = self.hover;
            match *event {
                RuntimeEvent::PointerMove { x, y } => {
                    let old = self.pointer;
                    self.pointer = (x as i32, y as i32);
                    if let Some(v) = &mut self.viewer {
                        if v.dragging {
                            v.x = (v.x + old.0 - self.pointer.0)
                                .clamp(0, v.width.saturating_sub(800) as i32);
                            v.y = (v.y + old.1 - self.pointer.1)
                                .clamp(0, v.height.saturating_sub(600) as i32);
                            self.dirty = true;
                        }
                    } else {
                        let hit = self.hit(config);
                        self.dirty |= hit != self.hover;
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
                        return Ok((None, self.exit()));
                    }
                    self.transition()?;
                }
                RuntimeEvent::PointerButton {
                    button: PointerButton::Primary,
                    state: KeyState::Released,
                }
                | RuntimeEvent::WindowFocused { focused: false } => {
                    if let Some(v) = &mut self.viewer {
                        v.dragging = false;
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
                    if self.fade < 1000 {
                        self.fade = 1000;
                        self.dirty = true;
                        continue;
                    }
                    if let Some(v) = &mut self.viewer
                        && (v.width > 800 || v.height > 600)
                        && matches!(event, RuntimeEvent::PointerButton { .. })
                    {
                        v.dragging = true;
                        continue;
                    }
                    if self.activate(config)? {
                        return Ok((None, true));
                    }
                    if self.action.is_some()
                        || self.replay_fade.is_some()
                        || self.exit_pulse.is_some()
                    {
                        break;
                    }
                }
                RuntimeEvent::Wheel { delta_y, .. } if self.viewer.is_none() && delta_y != 0.0 => {
                    self.move_page(delta_y > 0.0)
                }
                RuntimeEvent::Key {
                    code,
                    state: KeyState::Pressed | KeyState::Repeated,
                    ..
                } if self.viewer.is_none() => {
                    let stride = if self.tab == Tab::Music {
                        (9, 1)
                    } else {
                        (1, 5)
                    };
                    match code {
                        KeyCode::ArrowLeft => self.navigate(config, -stride.0),
                        KeyCode::ArrowRight => self.navigate(config, stride.0),
                        KeyCode::ArrowUp => self.navigate(config, -stride.1),
                        KeyCode::ArrowDown => self.navigate(config, stride.1),
                        KeyCode::PageUp => self.move_page(true),
                        KeyCode::PageDown => self.move_page(false),
                        _ => {}
                    }
                }
                _ => {}
            }
            if self.tab == Tab::Scene
                && self.hover != previous_hover
                && matches!(self.hover, Some(Hit::Item(_)))
            {
                self.cue = Some("sys_g004");
            }
        }
        if !self.dirty {
            return Ok((None, false));
        }
        let c = &mut self.commands;
        c.push(SceneCommand::clear([0, 0, 0, 255]));
        if let Some(v) = &self.viewer {
            let w = v.width.min(800);
            let h = v.height.min(600);
            draw(
                c,
                "view",
                RectI::new(v.x, v.y, w, h),
                400 - w as i32 / 2,
                300 - h as i32 / 2,
            );
        } else {
            if self.tab == Tab::Cg && self.loaded_page != Some(self.page) {
                upload(
                    c,
                    &mut self.system,
                    "cg",
                    &format!("sam_cg{:02}.bmp", self.page + 1),
                    710,
                    424,
                )?;
                self.loaded_page = Some(self.page);
            }
            draw(c, self.tab.base(), RectI::new(0, 0, 800, 600), 0, 0);
            chrome(c, self.tab, self.page, self.hover, self.exit_pulse);
            if self.tab == Tab::Music {
                songs(c, self.page, self.playing, self.hover);
            } else {
                thumbnails(c, &self.catalog, config, self.tab, self.page, self.hover);
            }
        }
        if self.fade < 1000 {
            if self.crossfade {
                c.push(SceneCommand::Sprite {
                    id: "dissolve".into(),
                    texture_id: "previous".into(),
                    source: None,
                    destination: RectI::new(0, 0, 800, 600),
                    opacity: (1000 - self.fade) as f32 / 1000.0,
                    blend: BlendMode::Alpha,
                });
            } else {
                c.push(SceneCommand::rect(
                    "fade",
                    0,
                    0,
                    800,
                    600,
                    [0, 0, 0, (255 - self.fade * 255 / 1000) as u8],
                ));
            }
        }
        let frame = self.cpu.capture_frame(c).map_err(|e| e.to_string())?;
        c.clear();
        self.dirty = false;
        let bytes = Arc::new(frame.bytes);
        self.last = Some(Arc::clone(&bytes));
        Ok((Some(bytes), false))
    }
}

fn chrome(c: &mut Commands, tab: Tab, page: usize, hover: Option<Hit>, exit_pulse: Option<u32>) {
    for (t, x, w, sx) in TABS {
        let sy = if tab == t || hover == Some(Hit::Tab(t)) {
            128
        } else {
            154
        };
        draw(c, "parts", RectI::new(sx, sy, w, 26), x, 80);
    }
    if let Some(ms) = exit_pulse {
        // 481600: 46E790 fills a one-degree sine table.
        let alpha = (f64::from(180 * ms / 300).to_radians().sin() * 254.) as u8;
        c.push(SceneCommand::Sprite {
            id: "exit-pulse".into(),
            texture_id: "parts".into(),
            source: Some(RectI::new(324, 0, 56, 22)),
            destination: RectI::new(727, 88, 56, 22),
            opacity: f32::from(alpha) / 255.,
            blend: BlendMode::Alpha,
        });
    } else if hover == Some(Hit::Exit) {
        draw(c, "parts", RectI::new(324, 0, 56, 22), 727, 88);
    }
    if tab != Tab::Scene {
        for i in 0..tab.pages() {
            let sy = if page == i || hover == Some(Hit::Page(i)) {
                202
            } else {
                180
            };
            draw(
                c,
                "parts",
                RectI::new(i as i32 * 23, sy, 23, 22),
                703 - (tab.pages() - i) as i32 * 23,
                22,
            );
        }
    }
    if tab == Tab::Cg {
        number(c, page + 1, 749, 29);
        number(c, tab.pages(), 770, 30);
    } else {
        number(c, page + 1, 755, 30);
        number(c, tab.pages(), 772, 30);
    }
}

fn songs(c: &mut Commands, page: usize, playing: Option<usize>, hover: Option<Hit>) {
    for (i, song) in (page * 18..TRACKS).take(18).enumerate() {
        let (x, y) = track(i);
        let bar = if playing == Some(song) {
            74
        } else if hover == Some(Hit::Item(i)) {
            37
        } else {
            0
        };
        draw(c, "drop", RectI::new(0, 0, 382, 53), x, y);
        draw(c, "bar", RectI::new(0, bar, 367, 37), x, y);
        draw(
            c,
            "names",
            RectI::new((song / 10 * 367) as i32, (song % 10 * 37) as i32, 367, 37),
            x,
            y,
        );
    }
    if let Some(Hit::Player(i)) = hover {
        draw(
            c,
            "parts",
            RectI::new(324, 22 + i as i32 * 42, 32, 42),
            688 + i as i32 * 32,
            46,
        );
    }
}

fn thumbnails(
    c: &mut Commands,
    catalog: &Catalog,
    config: &Config,
    tab: Tab,
    page: usize,
    hover: Option<Hit>,
) {
    let cg = tab == Tab::Cg;
    let mut collected = 0;
    let mut total = 0;
    for row in 0..if cg { ROWS } else { SCENES } {
        let variants = if cg { catalog.row(row).len() } else { 1 };
        let seen = if cg {
            (0..variants)
                .filter(|&j| config.gallery(row, j).expect("bounded E2 gallery index"))
                .count()
        } else {
            usize::from(config.global(0, row).expect("bounded E2 scene index"))
        };
        collected += seen;
        total += variants;
        if row / 20 != page {
            continue;
        }
        let i = row % 20;
        let (x, y) = grid(i);
        let sx = if hover == Some(Hit::Item(i)) { 0 } else { 162 };
        draw(c, "parts", RectI::new(sx, 0, 162, 128), x - 8, y - 11);
        if seen == 0 {
            continue;
        }
        draw(
            c,
            if cg { "cg" } else { "scene" },
            RectI::new((i % 5 * 142) as i32, (i / 5 * 106) as i32, 142, 106),
            x,
            y,
        );
        if cg {
            draw(c, "parts", RectI::new(264, 14, 40, 18), x + 94, y + 3);
            number(c, seen, x + 103, y + 7);
            draw(c, "digits", RectI::new(80, 0, 8, 11), x + 111, y + 7);
            number(
                c,
                variants,
                x + if variants >= 10 { 125 } else { 121 },
                y + 7,
            );
        }
    }
    number(c, collected, if cg { 734 } else { 746 }, 62);
    number(c, total, if cg { 768 } else { 769 }, 62);
}

#[test]
#[ignore = "requires local E2 gallery assets"]
fn local_samples_replay_fade_defers_transfer_and_restores_gallery() {
    let root =
        std::path::PathBuf::from(std::env::var_os("IG_GAME_ROOT").unwrap()).join("恋狱 ～月狂病～");
    let mut config = Config::initial(Revision::E2);
    config.set_global(0, 0, true).unwrap();
    let mut menu = Menu::new(&root, &config).unwrap();
    menu.tab = Tab::Scene;
    let over = |i| {
        let (x, y) = grid(i);
        RuntimeEvent::PointerMove {
            x: x as f32 + 1.,
            y: y as f32 + 1.,
        }
    };
    menu.tick(1000, &[over(1)], &mut config).unwrap();
    assert!(menu.take_selection_sound().is_none());
    menu.tick(0, &[over(0)], &mut config).unwrap();
    assert_eq!(menu.take_selection_sound(), Some("sys_g004"));
    menu.tick(0, &[over(0)], &mut config).unwrap();
    assert!(menu.take_selection_sound().is_none());
    let click = RuntimeEvent::PointerButton {
        button: PointerButton::Primary,
        state: KeyState::Pressed,
    };
    let initial = menu.tick(1000, &[click], &mut config).unwrap().0.unwrap();
    assert_eq!(menu.take_selection_sound(), Some("sys_g004"));
    assert!(!matches!(menu.take_action(), Some(Action::Replay(_))));
    let mid = menu.tick(250, &[], &mut config).unwrap().0.unwrap();
    assert!(initial.iter().zip(mid.iter()).any(|(a, b)| a > b));
    assert!(menu.take_action().is_none());
    let black = menu.tick(250, &[], &mut config).unwrap().0.unwrap();
    assert!(black.as_chunks::<4>().0.iter().all(|p| p[..3] == [0, 0, 0]));
    assert!(matches!(menu.take_action(),Some(Action::Replay(name)) if name==menu.catalog.scene(0)));
    let restored = menu.tick(1000, &[], &mut config).unwrap().0.unwrap();
    assert_eq!(restored.as_slice(), initial.as_slice());
    let exit = [
        RuntimeEvent::PointerMove { x: 731., y: 91. },
        RuntimeEvent::PointerButton {
            button: PointerButton::Primary,
            state: KeyState::Pressed,
        },
    ];
    let (base, closed) = menu.tick(0, &exit, &mut config).unwrap();
    assert!(!closed);
    assert_eq!(menu.take_selection_sound(), Some("sys_010"));
    let (peak, closed) = menu.tick(150, &[], &mut config).unwrap();
    assert!(!closed);
    assert!(base.unwrap() != peak.unwrap());
    assert!(!menu.tick(149, &[], &mut config).unwrap().1);
    assert!(menu.tick(1, &[], &mut config).unwrap().1);
}
