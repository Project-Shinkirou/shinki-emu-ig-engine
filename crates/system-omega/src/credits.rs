//! Spring Script.dll: B3 routes to state 39 or 41.
use crate::control::State;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credits {
    Cards,
    Scroll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub base: u8,
    pub card: u8,
    pub card_alpha: u8,
    pub white: u8,
    pub strips: [u16; 5],
    pub closing: u8,
}

// 10014470 starts the following strip once the previous offset exceeds 2048.
const fn at(pixel: u32) -> u32 {
    (pixel * 57450).div_ceil(2768)
}
const STRIP: u32 = at(2049);
const END: u32 = 2500 + 4 * STRIP + at(1301);
fn alpha(t: u32, ms: u32) -> u8 {
    (255 * t.min(ms) / ms) as u8
}

impl Credits {
    pub fn new(mode: u8) -> Self {
        if mode == 3 { Self::Scroll } else { Self::Cards }
    }
    pub fn music(self) -> &'static [u8] {
        match self {
            Self::Cards => b"eds",
            Self::Scroll => b"ed_short",
        }
    }
    pub fn skippable(self, state: &State) -> bool {
        state.config_bytes()[match self {
            Self::Cards => 0x14c,
            Self::Scroll => 0x155,
        }] != 0
    }
    pub fn frame(self, mut ms: u32) -> Option<Frame> {
        let mut f = Frame {
            base: 1,
            card: 0,
            card_alpha: 0,
            white: 0,
            strips: [0; 5],
            closing: 0,
        };
        if self == Self::Scroll {
            if ms >= END + 36000 {
                return None;
            }
            f.base = 0;
            f.white = if ms < 2500 {
                255 - alpha(ms, 2500)
            } else {
                alpha(ms.saturating_sub(END + 10000), 6000)
            };
            for (i, offset) in f.strips.iter_mut().enumerate() {
                let t = ms.saturating_sub(2500 + i as u32 * STRIP);
                let y = (2768 * t.min(57450) / 57450) as u16;
                *offset = if i == 4 {
                    y.min(1300)
                } else if y >= 2768 {
                    0
                } else {
                    y
                };
            }
            f.closing = if ms < END + 31000 {
                alpha(ms.saturating_sub(END + 16000), 5000)
            } else {
                255 - alpha(ms - END - 31000, 5000)
            };
            return Some(f);
        }
        // 10013E50: after cards 5 and 10 fade to white and change bases.
        for base in 1..=3 {
            f.base = base;
            if ms < 2500 {
                f.white = 255 - alpha(ms, 2500);
                return Some(f);
            }
            ms -= 2500;
            if ms < 42000 {
                f.card = (base - 1) * 5 + 1 + (ms / 8400) as u8;
                let t = ms % 8400;
                f.card_alpha = if t < 7200 {
                    alpha(t, 1200)
                } else {
                    255 - alpha(t - 7200, 1200)
                };
                return Some(f);
            }
            ms -= 42000;
            if base != 3 {
                if ms < 2000 {
                    f.white = alpha(ms, 2000);
                    return Some(f);
                }
                ms -= 2000;
            }
        }
        if ms >= 16200 {
            return None;
        }
        f.card = 16;
        f.card_alpha = alpha(ms, 1200);
        f.white = alpha(ms.saturating_sub(11200), 5000);
        Some(f)
    }
}

#[test]
fn cards_change_bases_under_white_and_keep_last_card() {
    let sample = |ms| Credits::Cards.frame(ms).unwrap();
    for start in [0, 46500, 93000] {
        assert_eq!(sample(start).white, 255);
        assert_eq!(sample(start + 2500).white, 0);
        assert_eq!(sample(start + 3700).card_alpha, 255);
        assert_eq!(sample(start + 43900).card_alpha, 128);
    }
    assert_eq!((sample(49000).base, sample(49000).card), (2, 6));
    assert_eq!((sample(137500).base, sample(137500).card), (3, 16));
    assert_eq!(sample(148700).card_alpha, 255);
    assert_eq!(sample(151200).white, 127);
    assert!(Credits::Cards.frame(153700).is_none());
}

#[test]
fn scroll_overlaps_adjacent_strips_and_holds_last_crop() {
    let sample = |ms| Credits::Scroll.frame(ms).unwrap();
    assert_eq!(sample(2500 + STRIP + at(100)).strips[1], 100);
    assert!(sample(2500 + STRIP + at(100)).strips[0] > 2048);
    assert_eq!(sample(END).strips, [0, 0, 0, 0, 1300]);
    assert_eq!(sample(END + 21000).closing, 255);
    assert_eq!(sample(END + 33500).closing, 128);
    assert!(Credits::Scroll.frame(END + 36000).is_none());
}
