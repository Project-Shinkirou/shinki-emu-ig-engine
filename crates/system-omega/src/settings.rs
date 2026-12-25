//! Script.dll 100055D0 / 10006140 and 10007820 / 10007B70.
use super::State;

const SLIDERS: [(i32, i32, usize); 6] = [
    (576, 112, 12),
    (852, 112, 16),
    (576, 171, 4),
    (852, 171, 8),
    (743, 509, 0xc8),
    (576, 261, 20),
];
const SWITCHES: [(i32, i32, usize); 7] = [
    (758, 302, 0xcd),
    (587, 212, 3),
    (758, 357, 0xd0),
    (587, 420, 0),
    (758, 473, 0xcc),
    (758, 562, 0xce),
    (758, 601, 0xcf),
];
const PREVIEWS: [&[u8]; 10] = [
    b"suo2815", b"may1087", b"rik1157", b"ich0603", b"rin0400", b"ner0290", b"yuz0319", b"dal0252",
    b"eri0420", b"etc0001",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Slider(usize),
    Switch(usize, bool),
    Voice,
    Sample(usize),
    Reset,
    Back,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Panel {
    pub voices: bool,
    pub hover: Option<Hit>,
}

impl Panel {
    fn sliders(self) -> impl Iterator<Item = (i32, i32, usize)> {
        (0..if self.voices { 10 } else { 6 }).map(move |i| {
            if self.voices {
                (
                    477 + 339 * (i / 5) as i32,
                    161 + 99 * (i % 5) as i32,
                    24 + 4 * i,
                )
            } else {
                SLIDERS[i]
            }
        })
    }
    pub fn point(&mut self, x: f32, y: f32) {
        let inside = |l: i32, t: i32, w: i32, h: i32| {
            (l as f32..(l + w) as f32).contains(&x) && (t as f32..(t + h) as f32).contains(&y)
        };
        self.hover = if inside(1052, 649, 38, 35) {
            Some(Hit::Back)
        } else if inside(1115, 649, 126, 35) {
            Some(Hit::Reset)
        } else if !self.voices && inside(816, 261, 156, 20) {
            Some(Hit::Voice)
        } else {
            self.sliders()
                .enumerate()
                .find_map(|(i, (l, t, _))| {
                    if inside(l, t, 120, 20) {
                        Some(Hit::Slider(i))
                    } else if self.voices && inside(l - 40, t - 71, 30, 29) {
                        Some(Hit::Sample(i))
                    } else {
                        None
                    }
                })
                .or_else(|| {
                    if self.voices {
                        None
                    } else {
                        SWITCHES.iter().enumerate().find_map(|(i, &(l, t, _))| {
                            if inside(l, t, 20, 20) {
                                Some(Hit::Switch(i, false))
                            } else if inside(863, t, 20, 20) {
                                Some(Hit::Switch(i, true))
                            } else {
                                None
                            }
                        })
                    }
                })
        };
    }
    pub fn set_slider(self, state: &mut State, i: usize, x: f32) {
        if let Some((l, _, at)) = self.sliders().nth(i) {
            let value = ((x - l as f32) / 11.).clamp(0., 10.) as u32 * 10;
            state.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    pub fn set_switch(self, state: &mut State, i: usize, enabled: bool) {
        state.bytes[SWITCHES[i].2] = u8::from(enabled);
    }
    pub fn reset(self, state: &mut State) {
        for (_, _, at) in self.sliders() {
            let value: u32 = match at {
                12 => 30,
                0xc8 => 60,
                _ => 50,
            };
            state.bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        if !self.voices {
            state.bytes[1..4].fill(0);
            state.bytes[0xcd..=0xd1].fill(0);
            state.bytes[0xcd] = 1;
        }
    }
    pub fn parts(self, state: &State, mut part: impl FnMut(i32, i32, i32, i32, u32, u32)) {
        for (i, (x, y, at)) in self.sliders().enumerate() {
            let value = u32::from_le_bytes(state.bytes[at..at + 4].try_into().unwrap()).min(100);
            part(
                x,
                y,
                0,
                if self.hover == Some(Hit::Slider(i)) {
                    20
                } else {
                    0
                },
                11 * (value / 10 + 1),
                20,
            );
            if self.voices && self.hover == Some(Hit::Sample(i)) {
                part(x - 40, y - 71, 130, 30, 30, 29);
            }
        }
        if !self.voices {
            for (l, y, at) in SWITCHES {
                part(if state.bytes[at] != 0 { 863 } else { l }, y, 0, 40, 20, 20);
            }
        }
        match self.hover {
            Some(Hit::Back) => part(1052, 649, 0, 80, 38, 35),
            Some(Hit::Reset) => part(1115, 649, 0, 150, 126, 35),
            Some(Hit::Voice) => part(816, 261, 0, 60, 156, 20),
            _ => {}
        }
    }
}
impl State {
    pub fn alternate_voice(&self) -> bool {
        self.bytes[0x10aa8] != 0
    }
    pub fn preview(&self, index: usize) -> (&'static [u8], f32) {
        let name = if index == 8 && self.alternate_voice() {
            b"eri0419".as_slice()
        } else {
            PREVIEWS[index]
        };
        let level =
            |at: usize| u32::from_le_bytes(self.bytes[at..at + 4].try_into().unwrap()).min(100);
        (
            name,
            (level(20) * level(24 + index * 4) / 100) as f32 / 100.,
        )
    }
}

#[test]
fn settings_ranges_and_resets_keep_progress_and_voice_levels_separate() {
    let mut state = State::default();
    state.mark_read(7);
    let mut panel = Panel::default();
    panel.point(696., 112.);
    assert_eq!(panel.hover, None);
    panel.point(695., 112.);
    assert_eq!(panel.hover, Some(Hit::Slider(0)));
    panel.set_slider(&mut state, 0, 695.);
    assert_eq!(state.gains(b"")[0], 1.);
    panel.set_switch(&mut state, 1, true);
    assert!(state.can_skip(8));
    panel.voices = true;
    panel.point(776., 486.);
    assert_eq!(panel.hover, Some(Hit::Sample(9)));
    panel.set_slider(&mut state, 9, 816.);
    assert_eq!(state.preview(9), (b"etc0001".as_slice(), 0.));
    state.bytes[0x10aa8] = 1;
    assert_eq!(state.preview(8).0, b"eri0419");
    panel.voices = false;
    panel.reset(&mut state);
    assert_eq!(state.preview(9).1, 0.);
    assert!(state.read(7));
    assert!(!state.can_skip(8));
    panel.voices = true;
    panel.reset(&mut state);
    assert_eq!(state.preview(9).1, 0.25);
    assert!(state.alternate_voice());
}
