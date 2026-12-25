//! Spring Script.dll 1002BA60, 1002CC60 and the five gallery states.
use crate::control::{Gallery, State};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Title,
    Extras,
    Cg,
    Music,
    Voice,
    Comic,
    Endings,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Item(usize),
    Back,
    Home,
    Page(usize),
    Previous,
    Play,
    Next,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Menu {
    pub page: Page,
    pub hover: Option<Target>,
    pub hidden: bool,
    pub confirmation: Option<Confirmation>,
    pub cg_page: usize,
    pub cg: Option<usize>,
    pub music: Option<usize>,
    pub playing: bool,
    pub comic: Option<usize>,
    pub panel: usize,
}

// 1002CE40 and 1002D320: pulse, hold, hide menu, then (start/quit only) black.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Confirmation {
    elapsed: u32,
}
impl Confirmation {
    pub fn advance(&mut self, ms: u32, pressed: bool, blackout: bool) -> bool {
        let boundary = match self.elapsed {
            0..800 => 800,
            800..1100 => 1100,
            1100..1600 => 1600,
            _ => 3600,
        };
        self.elapsed = if pressed {
            boundary
        } else {
            self.elapsed.saturating_add(ms).min(boundary)
        };
        self.elapsed >= if blackout { 3600 } else { 1600 }
    }
    pub fn layers(self) -> [u8; 4] {
        let angle = 180 * self.elapsed.min(800) / 800;
        let sine = |angle: u32| ((angle as f64).to_radians().sin() * 255.) as u8;
        let menu = 255 - 255 * self.elapsed.saturating_sub(1100).min(500) / 500;
        let black = 255 * self.elapsed.saturating_sub(1600).min(2000) / 2000;
        [
            menu as u8,
            255 - sine(angle.min(90)),
            sine(angle),
            black as u8,
        ]
    }
}

#[test]
fn confirmation_does_not_skip_the_next_menu() {
    let mut c = Confirmation::default();
    assert_eq!(c.layers(), [255, 255, 0, 0]);
    assert!(!c.advance(400, false, false));
    assert_eq!(c.layers(), [255, 0, 255, 0]);
    assert!(!c.advance(0, true, false));
    assert_eq!(c.layers(), [255, 0, 0, 0]);
    assert!(!c.advance(300, false, false));
    let mut start = c;
    assert!(c.advance(500, false, false));
    assert!(!start.advance(500, false, true));
    assert!(!start.advance(1000, false, true));
    assert_eq!(start.layers(), [0, 0, 0, 127]);
    assert!(start.advance(1000, false, true));
    assert_eq!(start.layers(), [0, 0, 0, 255]);
}

pub const TRACKS: [&[u8]; 19] = [
    b"bgm01", b"bgm01a", b"bgm02", b"bgm02a", b"bgm03", b"bgm04", b"bgm05", b"bgm06", b"bgm07",
    b"bgm08", b"bgm09", b"bgm10", b"bgm11", b"bgm12", b"bgm13", b"bgm14", b"bgm15", b"ops", b"eds",
];
pub const VOICES: [&[u8]; 8] = [
    b"c01nk99", b"c02or99", b"c03ay99", b"c04nj99", b"c05ny99", b"c06mk99", b"c07sa99", b"c08tm99",
];
pub const PAGES: [Page; 5] = [
    Page::Cg,
    Page::Music,
    Page::Voice,
    Page::Comic,
    Page::Endings,
];

impl Menu {
    pub fn hit(self, x: f32, y: f32, state: &State) -> Option<Target> {
        use Target::*;
        if self.hidden {
            return None;
        }
        let inside = |l: i32, t: i32, w: i32, h: i32| {
            (l as f32..(l + w) as f32).contains(&x) && (t as f32..(t + h) as f32).contains(&y)
        };
        if self.page == crate::title::Page::Title {
            return [137, 156, 145, 165, 136]
                .into_iter()
                .enumerate()
                .find_map(|(i, w)| {
                    ((i != 3 || state.unlocked(1)) && inside(1093, 148 + i as i32 * 102, w, 53))
                        .then_some(Item(i))
                });
        }
        if self.page == crate::title::Page::Extras {
            if inside(1194, 650, 38, 33) {
                return Some(Home);
            }
            return (0..5)
                .find(|&i| inside(78 + 231 * i as i32, 248, 200, 120))
                .map(Item);
        }
        if inside(1194, 650, 37, 35) {
            return Some(Home);
        }
        if inside(1041, 650, 117, 35) {
            return Some(Back);
        }
        match self.page {
            crate::title::Page::Cg => {
                if let Some(p) = (0..5).find(|&i| inside(1110 + 25 * i as i32, 599, 20, 20)) {
                    return Some(Page(p));
                }
                (0..if self.cg_page == 4 { 5 } else { 10 })
                    .find(|&i| {
                        inside(
                            78 + 231 * (i % 5) as i32,
                            158 + 180 * (i / 5) as i32,
                            200,
                            120,
                        ) && state.cg_unlocked(self.cg_page * 10 + i)
                    })
                    .map(Item)
            }
            crate::title::Page::Music => {
                for (i, t) in [Previous, Play, Next].into_iter().enumerate() {
                    if inside(483 + 110 * i as i32, 470, 95, 35) {
                        return Some(t);
                    }
                }
                (0..19)
                    .find(|&i| {
                        inside(
                            154 + 248 * (i % 4) as i32,
                            140 + 61 * (i / 4) as i32,
                            228,
                            32,
                        )
                    })
                    .map(Item)
            }
            crate::title::Page::Voice => (0..8)
                .find(|&i| {
                    inside(
                        194 + 231 * (i % 4) as i32,
                        158 + 180 * (i / 4) as i32,
                        200,
                        120,
                    )
                })
                .map(Item),
            crate::title::Page::Comic => {
                if self.comic.is_some() {
                    if inside(546, 88, 52, 26) {
                        return Some(Previous);
                    }
                    if inside(684, 88, 52, 26) {
                        return Some(Next);
                    }
                }
                (0..3)
                    .find(|&i| inside(51, 237 + 55 * i as i32, 228, 32))
                    .map(Item)
            }
            _ => None,
        }
    }
    pub fn move_track(&mut self, target: Target) {
        self.music = match target {
            Target::Item(i) => Some(i),
            Target::Previous => Some((self.music.unwrap_or(0) + 18) % 19),
            Target::Next => Some((self.music.unwrap_or(18) + 1) % 19),
            Target::Play => {
                self.playing = !self.playing;
                self.music.or(Some(0))
            }
            _ => return,
        };
        if target != Target::Play {
            self.playing = true;
        }
    }
}

impl State {
    pub fn cg_unlocked(&self, row: usize) -> bool {
        row < 45
            && self.config_bytes()[0x15f + row * 10..0x169 + row * 10]
                .iter()
                .any(|&v| v != 0)
    }
}

pub fn next_image<'a>(
    gallery: &'a Gallery,
    state: &State,
    index: usize,
) -> Option<(usize, &'static str, &'a [u8])> {
    if index >= 450 {
        return None;
    }
    (index..(index / 10 + 1) * 10).find_map(|i| {
        let folder = match state.config_bytes()[0x15f + i] {
            1 => "bgimage",
            2 => "fgimage",
            _ => return None,
        };
        Some((i, folder, gallery.name(i)?))
    })
}

#[test]
fn title_hit_excludes_gaps_and_gates_gallery() {
    let mut state = State::default();
    let menu = Menu::default();
    assert_eq!(menu.hit(1093., 148., &state), Some(Target::Item(0)));
    assert_eq!(menu.hit(1230., 148., &state), None);
    assert_eq!(menu.hit(1100., 201., &state), None);
    assert_eq!(menu.hit(1100., 455., &state), None);
    state
        .apply(crate::control::Command::Unlock(1), &mut 0)
        .unwrap();
    assert_eq!(menu.hit(1100., 455., &state), Some(Target::Item(3)));
    let mut music = Menu {
        page: Page::Music,
        ..Default::default()
    };
    music.move_track(Target::Previous);
    assert_eq!(music.music, Some(18));
    music.move_track(Target::Next);
    assert_eq!(music.music, Some(0));
    music.move_track(Target::Play);
    assert!(!music.playing);
}

#[derive(Default)]
pub struct Viewport {
    size: [u32; 2],
    offset: u32,
}
impl Viewport {
    pub fn resize(&mut self, w: u32, h: u32) {
        if self.size != [w, h] {
            self.size = [w, h];
            self.offset = 0;
        }
    }
    // 1002EC00 tests the sign only and uses a single displacement.
    pub fn wheel(&mut self, delta: f32) -> bool {
        let [w, h] = self.size;
        let (step, max) = match (w > 1280, h > 720) {
            (true, false) => (12, w - 1280),
            (false, true) => (8, h - 720),
            _ => return false,
        };
        let previous = self.offset;
        if delta < 0. {
            self.offset = self.offset.saturating_add(step).min(max);
        } else if delta > 0. {
            self.offset = self.offset.saturating_sub(step);
        }
        previous != self.offset
    }
    pub fn origin(&self) -> [i32; 2] {
        let [w, h] = self.size;
        let mut x = (1280 - w as i32) / 2;
        let mut y = (720 - h as i32) / 2;
        if w > 1280 && h <= 720 {
            x = -(self.offset as i32);
        }
        if h > 720 && w <= 1280 {
            y = -(self.offset as i32);
        }
        [x, y]
    }
}

#[test]
fn wheel_steps_by_axis_and_clamps_at_both_ends() {
    let mut view = Viewport::default();
    view.resize(1295, 700);
    assert_eq!(view.origin(), [0, 10]);
    assert!(!view.wheel(1.));
    assert!(view.wheel(-120.));
    assert_eq!(view.origin(), [-12, 10]);
    assert!(view.wheel(-1.));
    assert_eq!(view.origin(), [-15, 10]);
    assert!(!view.wheel(-1.));
    view.resize(1200, 732);
    assert_eq!(view.origin(), [40, 0]);
    view.wheel(-1.);
    assert_eq!(view.origin(), [40, -8]);
    view.wheel(-1.);
    assert_eq!(view.origin(), [40, -12]);
    view.wheel(1.);
    assert_eq!(view.origin(), [40, -4]);
    view.resize(1300, 740);
    assert!(!view.wheel(1.));
    assert_eq!(view.origin(), [-10, -10]);
}
