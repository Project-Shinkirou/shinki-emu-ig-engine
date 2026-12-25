//! 467DF0 maintains different hit, source and destination rectangles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    pub source: [i32; 2],
    pub at: [i32; 2],
    pub size: [u32; 2],
}

pub fn part(window: u8, index: usize) -> Option<Part> {
    if window == 1 {
        let y = *[394, 432, 462, 496, 526, 554, 320, 344, 368].get(index)?;
        let rows = [0, 40, 76, 112, 146, 182, 224, 254, 284, 314];
        return Some(Part {
            source: [0, rows[index]],
            at: [742, y],
            size: [46, (rows[index + 1] - rows[index]) as u32],
        });
    }
    let i = index as i32;
    Some(match index {
        0..=5 => Part {
            source: [68 * i, 0],
            at: [730, [458, 482, 504, 528, 550, 570][index]],
            size: [68, 30],
        },
        6..=8 => Part {
            source: [76 + 16 * (i - 6), 30],
            at: [687, 492 + 13 * (i - 6)],
            size: [16, 11],
        },
        9 if window != 10 => Part {
            source: [472, 0],
            at: [728, 400],
            size: [64, 62],
        },
        _ => return None,
    })
}

#[derive(Default)]
pub struct Hover {
    levels: [u32; 10],
}
impl Hover {
    pub fn tick(&mut self, index: Option<usize>, elapsed_ns: u64) -> bool {
        let elapsed = elapsed_ns.min(200_000_000) as u32;
        let mut changed = false;
        for (i, t) in self.levels.iter_mut().enumerate() {
            let old = *t;
            *t = if Some(i) == index {
                (*t + elapsed).min(200_000_000)
            } else {
                t.saturating_sub(elapsed)
            };
            changed |= old / 1_000_000 != *t / 1_000_000;
        }
        changed
    }
    pub fn visible(&self) -> impl Iterator<Item = (usize, u8)> + '_ {
        self.levels.iter().enumerate().filter_map(|(index, &t)| {
            let alpha = (255 * (t / 1_000_000) / 200) as u8;
            (alpha > 0).then_some((index, alpha))
        })
    }
}

#[test]
fn sidebar_crossfade_and_mode_specific_cells() {
    let mut hover = Hover::default();
    assert!(hover.tick(Some(2), 200_000_000));
    assert!(!hover.tick(Some(2), 1_000_000));
    hover.tick(Some(8), 100_000_000);
    assert_eq!(hover.visible().collect::<Vec<_>>(), [(2, 127), (8, 127)]);
    hover.tick(None, u64::MAX);
    assert!(hover.visible().next().is_none());
    assert_eq!(part(0, 2).unwrap().source, [136, 0]);
    assert_eq!(part(0, 8).unwrap().at, [687, 518]);
    assert_eq!(part(1, 8).unwrap().source, [0, 284]);
    assert!(part(1, 9).is_none());
    assert!(part(10, 9).is_none());
}
